import QtQuick
import QtQuick.Controls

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
// Layout follows docs/mockups/ui-firstrun.html §1: one review page (not a
// wizard), a five-step strip that prints the real `importState` sequence, the
// two consent cards, the "if you skip" answer, then every dropped field and
// layout limit before Import.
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
    // The five real importState phases, left to right (mockup §1 steps strip).
    readonly property var importSteps: [qsTr("Review"), qsTr("Converting"),
                                        qsTr("Settings"), qsTr("Scenes"),
                                        qsTr("Applied")]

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

    // ------------------------------------------------------- step strip state
    // 0 review · 1 converting · 2 settings · 3 collection · 4 applied
    function stepIndex() {
        const state = migrateBridge.importState
        if (state === "converting" || state === "failed")
            return 1
        if (state === "settings")
            return 2
        if (state === "collection")
            return 3
        if (state === "applied")
            return 4
        return 0
    }

    // done | on | bad | pending — read from migrateBridge.importState only.
    function stepState(index) {
        const state = migrateBridge.importState
        if (state === "failed") {
            if (index === 0)
                return "done"
            return index === 1 ? "bad" : "pending"
        }
        if (state === "skipped")
            return index === 0 ? "done" : "pending"
        if (state === "applied")
            return index <= 4 ? "done" : "pending"
        const at = firstRunDialog.stepIndex()
        if (index < at)
            return "done"
        return index === at ? "on" : "pending"
    }

    function stepInk(state) {
        if (state === "done")
            return Theme.ok
        if (state === "on")
            return Theme.accent
        if (state === "bad")
            return Theme.rec
        return Theme.faint
    }

    // ------------------------------------------------------- discovery values
    // The active profile/collection, never a picker: the crate already decided
    // which one is active. Everything here is read-only.
    function activeEntry(list) {
        if (list === undefined || list === null)
            return null
        for (var i = 0; i < list.length; ++i) {
            if (list[i].active)
                return list[i]
        }
        return list.length > 0 ? list[0] : null
    }

    function entryValue(list, key, fallback) {
        const entry = firstRunDialog.activeEntry(list)
        if (entry === null || entry === undefined)
            return fallback
        const value = entry[key]
        return value === undefined || value === null || value === ""
               ? fallback : "" + value
    }

    // Non-active files keep their name and parse state; the crate still reports
    // them and a parse failure is not hidden behind the active card.
    function otherSummary(list) {
        if (list === undefined || list === null)
            return ""
        var parts = []
        for (var i = 0; i < list.length; ++i) {
            if (!list[i].active)
                parts.push("" + list[i].name + " (" + list[i].parse + ")")
        }
        return parts.join(", ")
    }

    function entryDetail(list) {
        return firstRunDialog.entryValue(list, "detail", "")
    }

    // The models carry booleans as QVariant bools; entryValue() stringifies,
    // so the ACTIVE test needs its own flag read.
    function entryFlag(list, key) {
        const entry = firstRunDialog.activeEntry(list)
        if (entry === null || entry === undefined)
            return false
        return entry[key] === true
    }

    function parseInk(state) {
        if (state === "ok")
            return Theme.ok
        if (state === "missing")
            return Theme.faint
        return Theme.warn
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: Theme.uppercaseHeaders ? 1.2 : 1
        font.weight: Font.DemiBold
    }

    component Mono: Text {
        width: parent ? parent.width : 0
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        elide: Text.ElideMiddle
    }

    // Kept for callers that drew a body paragraph through the dialog; the
    // review page composes its own copy from Text now.
    component Body: Text {
        width: parent ? parent.width : 0
        color: Theme.muted
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontBody
        lineHeight: Theme.leadingBody
        lineHeightMode: Text.FixedHeight
        wrapMode: Text.WordWrap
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
    Column {
        anchors.fill: parent
        spacing: 0

        // ------------------------------------------------ step strip (fixed)
        Item {
            id: stepStrip
            width: parent.width
            height: Theme.space3 + 16 + Theme.space3
            // The strip is the real phase sequence, not a wizard: it prints
            // where `migrateBridge.importState` is, including a failed step.
            Rectangle {
                anchors.fill: parent
                color: Theme.chrome
            }

            Row {
                anchors.left: parent.left
                anchors.leftMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                spacing: Theme.space3

                Repeater {
                    model: firstRunDialog.importSteps

                    Row {
                        id: stepRow
                        required property int index
                        required property var modelData
                        readonly property string state: firstRunDialog.stepState(index)
                        spacing: Theme.space2

                        Rectangle {
                            width: 16
                            height: 16
                            radius: Theme.pill(height)
                            anchors.verticalCenter: parent.verticalCenter
                            color: stepRow.state === "pending"
                                   ? "transparent"
                                   : Qt.rgba(stepRowInk.r, stepRowInk.g, stepRowInk.b, 0.14)
                            border.width: Theme.borderWidth
                            border.color: stepRow.state === "pending"
                                          ? Theme.border : stepRowInk
                            readonly property color stepRowInk:
                                firstRunDialog.stepInk(stepRow.state)

                            Text {
                                anchors.centerIn: parent
                                visible: stepRow.state !== "done"
                                text: "" + (stepRow.index + 1)
                                color: firstRunDialog.stepInk(stepRow.state)
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                            }

                            Icon {
                                anchors.centerIn: parent
                                visible: stepRow.state === "done"
                                name: "check"
                                size: Theme.iconSm
                                color: firstRunDialog.stepInk(stepRow.state)
                                tinted: true
                            }
                        }

                        Text {
                            anchors.verticalCenter: parent.verticalCenter
                            text: stepRow.modelData
                            color: stepRow.state === "pending" ? Theme.faint
                                   : stepRow.state === "bad" ? Theme.rec
                                                             : Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            font.weight: stepRow.state === "on" ? Font.DemiBold
                                                                : Font.Normal
                        }

                        Rectangle {
                            width: 20
                            height: Theme.borderWidth
                            color: Theme.border
                            anchors.verticalCenter: parent.verticalCenter
                            visible: stepRow.index < firstRunDialog.importSteps.length - 1
                        }
                    }
                }
            }

            Text {
                anchors.right: parent.right
                anchors.rightMargin: Theme.space6
                anchors.verticalCenter: parent.verticalCenter
                visible: firstRunDialog.width > 620
                text: "importState · " + migrateBridge.importState
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
            }
        }

        Rectangle {
            width: parent.width
            height: Theme.dividerWidth
            color: Theme.lineSoft
        }

        // ------------------------------------------------- scrollable body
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
            width: parent.width
            height: Math.max(0, parent.height - stepStrip.height - Theme.dividerWidth)
            clip: true
            contentWidth: availableWidth
            ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

            Item {
                id: bodyHost
                width: scroll.availableWidth
                height: bodyColumn.height + Theme.space5 * 2

                Column {
                    id: bodyColumn
                    x: Theme.space6
                    y: Theme.space5
                    width: parent.width - Theme.space6 * 2
                    spacing: Theme.space4

                    // ------------------------------------ unavailable / absent
                    Rectangle {
                        width: parent.width
                        height: unavailableColumn.height + Theme.space4 * 2
                        visible: !migrateBridge.available
                        color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.06)
                        border.width: Theme.borderWidth
                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.28)
                        radius: Theme.radiusSm

                        Rectangle {
                            width: 2
                            height: parent.height
                            radius: 1
                            color: Theme.warn
                        }

                        Column {
                            id: unavailableColumn
                            x: Theme.space4
                            y: Theme.space4
                            width: parent.width - Theme.space4 * 2
                            spacing: Theme.space2

                            SectionLabel { text: qsTr("MIGRATION UNAVAILABLE") }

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

                    Rectangle {
                        width: parent.width
                        height: nothingColumn.height + Theme.space4 * 2
                        visible: migrateBridge.available && !migrateBridge.busy
                                 && !migrateBridge.found
                        color: Theme.panelFill
                        border.width: Theme.borderWidth
                        border.color: Theme.border
                        radius: Theme.radiusSm

                        Column {
                            id: nothingColumn
                            x: Theme.space4
                            y: Theme.space4
                            width: parent.width - Theme.space4 * 2
                            spacing: Theme.space2

                            SectionLabel { text: qsTr("NO CLASSIC PROFILE FOUND") }

                            Text {
                                width: parent.width
                                text: migrateBridge.discoverText
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                wrapMode: Text.WrapAnywhere
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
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

                    // --------------------------------------------------- found
                    Column {
                        width: parent.width
                        visible: migrateBridge.found
                        spacing: Theme.space4

                        // Welcome: what this screen does and does not do.
                        Column {
                            width: parent.width
                            spacing: Theme.space1

                            SectionLabel { text: qsTr("FIRST LAUNCH · QT SHELL") }

                            Text {
                                width: parent.width
                                text: qsTr("Your classic profile is still here.")
                                color: Theme.text
                                font.family: Theme.displayFont
                                font.pixelSize: Theme.fontHeading
                                font.weight: Font.DemiBold
                                elide: Text.ElideRight
                            }

                            Text {
                                width: parent.width
                                text: qsTr("A settings file and a scene collection were found. This "
                                           + "screen copies what you choose into this profile through "
                                           + "the engine — it does not move, delete or edit the classic "
                                           + "files.")
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }

                        // The three facts the consent rests on.
                        Rectangle {
                            width: parent.width
                            height: factColumn.height + Theme.space2 * 2
                            color: Theme.panelFill
                            border.width: Theme.borderWidth
                            border.color: Theme.border
                            radius: Theme.radiusSm

                            Column {
                                id: factColumn
                                x: Theme.space3
                                y: Theme.space2
                                width: parent.width - Theme.space3 * 2
                                spacing: 0

                                Repeater {
                                    model: [
                                        qsTr("Read in place. The classic app keeps its settings and "
                                             + "scenes; this profile gets its own copy."),
                                        qsTr("Two choices, both on. Settings carries outputs and "
                                             + "hotkeys; the scene collection carries scenes, sources "
                                             + "and filters."),
                                        qsTr("Nothing before Import. Closing or skipping leaves every "
                                             + "file exactly as it is.")
                                    ]

                                    Item {
                                        id: factRow
                                        required property int index
                                        required property var modelData
                                        width: parent.width
                                        height: factText.implicitHeight + Theme.space2 * 2

                                        Row {
                                            id: factContent
                                            width: parent.width
                                            spacing: Theme.space3

                                            Rectangle {
                                                width: 14
                                                height: 14
                                                radius: 3
                                                color: Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                               Theme.accent.b, 0.12)
                                                border.width: Theme.borderWidth
                                                border.color: Qt.rgba(Theme.accent.r,
                                                                      Theme.accent.g,
                                                                      Theme.accent.b, 0.35)
                                                y: Theme.space1

                                                Text {
                                                    anchors.centerIn: parent
                                                    text: "" + (factRow.index + 1)
                                                    color: Theme.text
                                                    font.family: Theme.monoFont
                                                    font.pixelSize: Theme.fontMicro
                                                }
                                            }

                                            Text {
                                                id: factText
                                                width: factContent.width - 14 - Theme.space3
                                                text: factRow.modelData
                                                color: Theme.muted
                                                font.family: Theme.uiFont
                                                font.pixelSize: Theme.fontTable
                                                lineHeight: Theme.leadingTable
                                                lineHeightMode: Text.FixedHeight
                                                wrapMode: Text.WordWrap
                                            }
                                        }

                                        Rectangle {
                                            width: parent.width
                                            height: Theme.dividerWidth
                                            y: parent.height - height
                                            visible: factRow.index < 2
                                            color: Theme.lineSoft
                                        }
                                    }
                                }
                            }
                        }

                        // Discovery source, once: where the files were read.
                        Item {
                            width: parent.width
                            height: foundInText.implicitHeight

                            SectionLabel {
                                id: foundInLabel
                                text: qsTr("FOUND IN")
                                y: (parent.height - height) / 2
                            }

                            Mono {
                                id: foundInText
                                x: foundInLabel.width + Theme.space3
                                width: parent.width - foundInLabel.width - Theme.space3
                                text: migrateBridge.configDir
                                      + (migrateBridge.envOverride
                                         ? "  ·  FERROUS_CONFIG_DIR" : "")
                                elide: Text.ElideMiddle
                            }
                        }

                        Text {
                            width: parent.width
                            text: migrateBridge.discoverText
                            color: Theme.muted
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            wrapMode: Text.WrapAnywhere
                            lineHeight: Theme.leadingTable
                            lineHeightMode: Text.FixedHeight
                        }

                        // Import failed: the engine's own text, verbatim.
                        Rectangle {
                            width: parent.width
                            height: failedColumn.height + Theme.space4 * 2
                            visible: migrateBridge.importState === "failed"
                            color: Qt.rgba(Theme.rec.r, Theme.rec.g, Theme.rec.b, 0.07)
                            border.width: Theme.borderWidth
                            border.color: Qt.rgba(Theme.rec.r, Theme.rec.g, Theme.rec.b, 0.40)
                            radius: Theme.radiusSm

                            Rectangle {
                                width: 2
                                height: parent.height
                                radius: 1
                                color: Theme.rec
                            }

                            Column {
                                id: failedColumn
                                x: Theme.space4
                                y: Theme.space4
                                width: parent.width - Theme.space4 * 2
                                spacing: Theme.space2

                                Row {
                                    spacing: Theme.space2

                                    Icon {
                                        name: "warning"
                                        size: Theme.iconSm
                                        color: Theme.rec
                                        tinted: true
                                        anchors.verticalCenter: parent.verticalCenter
                                    }

                                    Text {
                                        text: qsTr("IMPORT FAILED")
                                        color: Theme.rec
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 1
                                        font.weight: Font.DemiBold
                                        anchors.verticalCenter: parent.verticalCenter
                                    }
                                }

                                Text {
                                    width: parent.width
                                    text: migrateBridge.importText
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    lineHeight: Theme.leadingBody
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    text: "state: " + migrateBridge.importState
                                          + "  ·  answer not saved"
                                          + (migrateBridge.libraryPath !== ""
                                             ? "\nDLL: " + migrateBridge.libraryPath : "")
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    lineHeight: 14
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WrapAnywhere
                                }

                                Text {
                                    width: parent.width
                                    text: qsTr("The read side worked — both files parsed. Only the "
                                               + "write through the engine failed, so the answer is "
                                               + "not saved and this screen returns on the next "
                                               + "launch.")
                                    color: Theme.muted
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    lineHeight: Theme.leadingTable
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }

                        // ---------------------------------------- consent cards
                        Row {
                            id: importCards
                            width: parent.width
                            spacing: Theme.space3

                            Rectangle {
                                id: settingsCard
                                width: (importCards.width - importCards.spacing) / 2
                                height: settingsCardColumn.height + Theme.space3 * 2
                                radius: Theme.radiusSm
                                color: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.06)
                                border.width: Theme.borderWidth
                                border.color: migrateBridge.settingsState === "ok"
                                              ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                        Theme.accent.b, 0.42)
                                              : Theme.border

                                Column {
                                    id: settingsCardColumn
                                    x: Theme.space3
                                    y: Theme.space3
                                    width: parent.width - Theme.space3 * 2
                                    spacing: Theme.space2

                                    FerrousCheck {
                                        id: settingsCheck
                                        checked: migrateBridge.wantSettings
                                        enabled: migrateBridge.settingsState === "ok"
                                                 && !firstRunDialog.applying
                                        font.pixelSize: Theme.fontBody
                                        text: qsTr("Settings")
                                        onToggled: migrateBridge.wantSettings = checked
                                    }

                                    Chip {
                                        label: firstRunDialog.entryFlag(
                                                   migrateBridge.profiles, "active")
                                               ? "ACTIVE · " + firstRunDialog.entryValue(
                                                     migrateBridge.profiles, "parse", "missing")
                                               : firstRunDialog.entryValue(
                                                     migrateBridge.profiles, "role", "-")
                                                 + " · " + firstRunDialog.entryValue(
                                                     migrateBridge.profiles, "parse", "missing")
                                        ink: firstRunDialog.parseInk(
                                                 firstRunDialog.entryValue(
                                                     migrateBridge.profiles, "parse", "missing"))
                                    }

                                    Text {
                                        width: parent.width
                                        text: migrateBridge.settingsState === "ok"
                                              ? firstRunDialog.countText("destinations")
                                                + " destination(s) · "
                                                + firstRunDialog.countText("hotkeys") + " hotkey(s)"
                                                + "\n"
                                                + firstRunDialog.countText("links") + " link(s) · "
                                                + firstRunDialog.countText("recording_presets")
                                                + " recording preset(s) · "
                                                + firstRunDialog.countText("soundboard_pads")
                                                + " pad(s)"
                                              : qsTr("no settings file to import")
                                        color: Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        lineHeight: 15
                                        lineHeightMode: Text.FixedHeight
                                        wrapMode: Text.WordWrap
                                    }

                                    Mono {
                                        width: parent.width
                                        text: firstRunDialog.entryValue(
                                                  migrateBridge.profiles, "path", "-")
                                        elide: Text.ElideMiddle
                                    }

                                    Text {
                                        width: parent.width
                                        visible: text !== ""
                                        text: firstRunDialog.entryDetail(migrateBridge.profiles)
                                        color: Theme.warn
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        lineHeight: 14
                                        lineHeightMode: Text.FixedHeight
                                        wrapMode: Text.WrapAnywhere
                                    }

                                    Text {
                                        width: parent.width
                                        visible: text !== ""
                                        text: qsTr("also found: ") + firstRunDialog.otherSummary(
                                                  migrateBridge.profiles)
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }
                                }
                            }

                            Rectangle {
                                id: collectionCard
                                width: (importCards.width - importCards.spacing) / 2
                                height: collectionCardColumn.height + Theme.space3 * 2
                                radius: Theme.radiusSm
                                color: Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.06)
                                border.width: Theme.borderWidth
                                border.color: migrateBridge.collectionState === "ok"
                                              ? Qt.rgba(Theme.accent.r, Theme.accent.g,
                                                        Theme.accent.b, 0.42)
                                              : Theme.border

                                Column {
                                    id: collectionCardColumn
                                    x: Theme.space3
                                    y: Theme.space3
                                    width: parent.width - Theme.space3 * 2
                                    spacing: Theme.space2

                                    FerrousCheck {
                                        id: collectionCheck
                                        checked: migrateBridge.wantCollection
                                        enabled: migrateBridge.collectionState === "ok"
                                                 && !firstRunDialog.applying
                                        font.pixelSize: Theme.fontBody
                                        text: qsTr("Scene collection")
                                        onToggled: migrateBridge.wantCollection = checked
                                    }

                                    Chip {
                                        label: firstRunDialog.entryFlag(
                                                   migrateBridge.collections, "active")
                                               ? "ACTIVE · " + firstRunDialog.entryValue(
                                                     migrateBridge.collections, "parse", "missing")
                                               : firstRunDialog.entryValue(
                                                     migrateBridge.collections, "role", "-")
                                                 + " · " + firstRunDialog.entryValue(
                                                     migrateBridge.collections, "parse", "missing")
                                        ink: firstRunDialog.parseInk(
                                                 firstRunDialog.entryValue(
                                                     migrateBridge.collections, "parse", "missing"))
                                    }

                                    Text {
                                        width: parent.width
                                        text: migrateBridge.collectionState === "ok"
                                              ? firstRunDialog.countText("scenes") + " scene(s) · "
                                                + firstRunDialog.countText("sources") + " source(s)"
                                                + "\n"
                                                + firstRunDialog.countText("video_filters")
                                                + " video filter(s) · "
                                                + firstRunDialog.countText("audio_filters")
                                                + " audio filter(s)"
                                              : qsTr("no scene collection to import")
                                        color: Theme.muted
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMeta
                                        lineHeight: 15
                                        lineHeightMode: Text.FixedHeight
                                        wrapMode: Text.WordWrap
                                    }

                                    Mono {
                                        width: parent.width
                                        text: firstRunDialog.entryValue(
                                                  migrateBridge.collections, "path", "-")
                                        elide: Text.ElideMiddle
                                    }

                                    Text {
                                        width: parent.width
                                        visible: text !== ""
                                        text: firstRunDialog.entryDetail(migrateBridge.collections)
                                        color: Theme.warn
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        lineHeight: 14
                                        lineHeightMode: Text.FixedHeight
                                        wrapMode: Text.WrapAnywhere
                                    }

                                    Text {
                                        width: parent.width
                                        visible: text !== ""
                                        text: qsTr("also found: ") + firstRunDialog.otherSummary(
                                                  migrateBridge.collections)
                                        color: Theme.faint
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        elide: Text.ElideRight
                                    }
                                }
                            }
                        }

                        Text {
                            width: parent.width
                            text: qsTr("Both are on by default. Import replaces the classic profile's "
                                       + "settings and/or the live scene collection only; it does not "
                                       + "copy files and does not change anything until you press "
                                       + "Import.")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            lineHeight: Theme.leadingTable
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WordWrap
                        }

                        // Overwrite confirmation (only when the engine already
                        // has scenes).
                        Rectangle {
                            width: parent.width
                            height: overwriteColumn.height + Theme.space3 * 2
                            visible: migrateBridge.overwriteRequired
                            color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.06)
                            border.width: Theme.borderWidth
                            border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.28)
                            radius: Theme.radiusSm

                            Rectangle {
                                width: 2
                                height: parent.height
                                radius: 1
                                color: Theme.warn
                            }

                            Column {
                                id: overwriteColumn
                                x: Theme.space4
                                y: Theme.space3
                                width: parent.width - Theme.space4 * 2
                                spacing: Theme.space2

                                SectionLabel { text: qsTr("REPLACES THE LIVE COLLECTION") }

                                FerrousCheck {
                                    id: overwriteCheck
                                    checked: migrateBridge.overwriteConfirmed
                                    enabled: !firstRunDialog.applying
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontBody
                                    text: qsTr("Replace the scene collection already open in this "
                                               + "Qt profile")
                                    onToggled: migrateBridge.overwriteConfirmed = checked
                                }

                                Text {
                                    width: parent.width
                                    text: qsTr("This Qt profile already has scenes of its own. "
                                               + "Importing the classic collection replaces the live "
                                               + "collection; the classic files themselves are only "
                                               + "read.")
                                    color: Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    lineHeight: Theme.leadingTable
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }

                        // "If you skip" is an answer, not a dismissal.
                        Rectangle {
                            width: parent.width
                            height: skipColumn.height + Theme.space3 * 2
                            color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.06)
                            border.width: Theme.borderWidth
                            border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.28)
                            radius: Theme.radiusSm

                            Rectangle {
                                width: 2
                                height: parent.height
                                radius: 1
                                color: Theme.warn
                            }

                            Column {
                                id: skipColumn
                                x: Theme.space4
                                y: Theme.space3
                                width: parent.width - Theme.space4 * 2
                                spacing: Theme.space1

                                SectionLabel {
                                    text: qsTr("IF YOU SKIP")
                                    color: Theme.warn
                                }

                                Text {
                                    width: parent.width
                                    text: qsTr("This profile keeps its own settings and scenes and the "
                                               + "classic profile stays untouched. Your answer is "
                                               + "remembered, so this screen will not appear again on "
                                               + "launch. Reopen it from View → Settings… → "
                                               + "Migrate from the classic app…")
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    lineHeight: Theme.leadingTable
                                    lineHeightMode: Text.FixedHeight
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
                            text: qsTr("WHAT WILL BE DROPPED (%1 FIELD%2)")
                                  .arg(migrateBridge.willDrop.length)
                                  .arg(migrateBridge.willDrop.length === 1 ? "" : "S")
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
                            text: migrateBridge.invalidFields.length
                                  + qsTr(" value(s) had the wrong type or were out of range and will "
                                         + "use their defaults.")
                            color: Theme.warn
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            wrapMode: Text.WordWrap
                            lineHeight: Theme.leadingTable
                            lineHeightMode: Text.FixedHeight
                        }

                        Text {
                            width: parent.width
                            visible: migrateBridge.adjustedFields.length > 0
                            text: migrateBridge.adjustedFields.length
                                  + qsTr(" value(s) will be clamped or converted by the current "
                                         + "settings rules.")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            wrapMode: Text.WordWrap
                            lineHeight: Theme.leadingTable
                            lineHeightMode: Text.FixedHeight
                        }

                        Text {
                            width: parent.width
                            visible: migrateBridge.convertedFields.length > 0
                            text: migrateBridge.convertedFields.length
                                  + qsTr(" legacy value(s) fold into their current field (for example "
                                         + "ui.reduce_motion).")
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
                            wrapMode: Text.WordWrap
                            lineHeight: Theme.leadingTable
                            lineHeightMode: Text.FixedHeight
                        }
                    }

                    // -------------------------------------- unsupported sources
                    Column {
                        width: parent.width
                        visible: migrateBridge.skippedSources.length > 0
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("UNSUPPORTED SOURCES (%1)").arg(
                                      migrateBridge.skippedSources.length)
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
                                lineHeight: 14
                                lineHeightMode: Text.FixedHeight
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
                                  ? qsTr("DOCK LAYOUT — APPLIED")
                                  : migrateBridge.layoutApplyState === "refused"
                                    ? qsTr("DOCK LAYOUT — NOT APPLIED")
                                    : qsTr("DOCK LAYOUT — APPLIED ON IMPORT")
                        }

                        Rectangle {
                            width: parent.width
                            height: layoutNoteColumn.height + Theme.space3 * 2
                            color: Theme.panelFill
                            border.width: Theme.borderWidth
                            border.color: migrateBridge.layoutApplied
                                          ? Qt.rgba(Theme.ok.r, Theme.ok.g, Theme.ok.b, 0.42)
                                          : migrateBridge.layoutApplyState === "refused"
                                            ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b,
                                                      0.42)
                                            : Theme.border
                            radius: Theme.radiusSm

                            Column {
                                id: layoutNoteColumn
                                x: Theme.space4
                                y: Theme.space3
                                width: parent.width - Theme.space4 * 2
                                spacing: Theme.space2

                                // Status line: what was applied (or why not).
                                Text {
                                    width: parent.width
                                    visible: migrateBridge.layoutApplyText !== ""
                                    text: migrateBridge.layoutApplyText
                                    color: migrateBridge.layoutApplied ? Theme.ok : Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    lineHeight: Theme.leadingTable
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    visible: !migrateBridge.layoutApplied
                                             && migrateBridge.layoutApplyState !== "refused"
                                    text: qsTr("The classic arrangement is applied through the Qt "
                                               + "dock layout when you press Import: the same panels, "
                                               + "the same order, the same tab groups. Nothing is "
                                               + "applied before that.")
                                    color: Theme.text
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontTable
                                    lineHeight: Theme.leadingTable
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    text: "state: " + migrateBridge.layout.state
                                          + "  ·  docks mapped: "
                                          + firstRunDialog.layoutMappedCount()
                                          + "  ·  floating windows: "
                                          + migrateBridge.layout.floatingWindows
                                          + "  ·  simple mode: "
                                          + (migrateBridge.layout.simpleMode ? "yes" : "no")
                                    color: Theme.muted
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    lineHeight: 14
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }

                                Text {
                                    width: parent.width
                                    visible: firstRunDialog.layoutLabels() !== ""
                                    text: "mapped: " + firstRunDialog.layoutLabels()
                                    color: Theme.faint
                                    font.family: Theme.monoFont
                                    font.pixelSize: Theme.fontMicro
                                    lineHeight: 14
                                    lineHeightMode: Text.FixedHeight
                                    wrapMode: Text.WordWrap
                                }
                            }
                        }

                        // What a KDDW projection cannot carry. After an apply
                        // the per-plan entries (custom docks, crate warnings)
                        // come first, then the fixed limits.
                        Text {
                            width: parent.width
                            text: "cannot carry over ("
                                  + firstRunDialog.notCarriedLabels().length + ")"
                            color: Theme.faint
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontTable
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
                                lineHeight: 14
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }
                    }

                    // ------------------------------------------------ warnings
                    Column {
                        width: parent.width
                        visible: migrateBridge.warnings.length > 0
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("WARNINGS (%1)").arg(migrateBridge.warnings.length)
                        }

                        Repeater {
                            model: migrateBridge.warnings

                            Text {
                                required property var modelData
                                width: parent.width
                                text: "! " + modelData
                                color: Theme.warn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                lineHeight: 14
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }

                    // ------------------------------------------------ blockers
                    Column {
                        width: parent.width
                        visible: migrateBridge.blocking.length > 0
                        spacing: Theme.space2

                        SectionLabel {
                            text: qsTr("BLOCKERS (%1)").arg(migrateBridge.blocking.length)
                            color: Theme.rec
                        }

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
                                lineHeight: 14
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                    }

                    // Secret policy (count only, never a value).
                    Text {
                        width: parent.width
                        visible: migrateBridge.secrets.length > 0
                        text: migrateBridge.secrets.length
                              + qsTr(" secret value(s) are carried into the engine without being "
                                     + "shown here or written to a log.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                        wrapMode: Text.WordWrap
                    }

                    // Import result. The engine's text is the banner; the note
                    // says the answer is persisted.
                    Rectangle {
                        width: parent.width
                        height: resultColumn.height + Theme.space4 * 2
                        visible: migrateBridge.importText !== "" && firstRunDialog.finished
                        color: migrateBridge.importState === "applied"
                               ? Qt.rgba(Theme.ok.r, Theme.ok.g, Theme.ok.b, 0.07)
                               : migrateBridge.importState === "failed"
                                 ? Qt.rgba(Theme.rec.r, Theme.rec.g, Theme.rec.b, 0.07)
                                 : Theme.panelFill
                        border.width: Theme.borderWidth
                        border.color: migrateBridge.importState === "applied"
                                      ? Qt.rgba(Theme.ok.r, Theme.ok.g, Theme.ok.b, 0.42)
                                      : migrateBridge.importState === "failed"
                                        ? Qt.rgba(Theme.rec.r, Theme.rec.g, Theme.rec.b, 0.40)
                                        : Theme.border
                        radius: Theme.radiusSm

                        Rectangle {
                            width: 2
                            height: parent.height
                            radius: 1
                            color: migrateBridge.importState === "applied" ? Theme.ok
                                   : migrateBridge.importState === "failed" ? Theme.rec
                                                                            : Theme.border
                        }

                        Column {
                            id: resultColumn
                            x: Theme.space4
                            y: Theme.space4
                            width: parent.width - Theme.space4 * 2
                            spacing: Theme.space1

                            Text {
                                width: parent.width
                                text: migrateBridge.importText
                                color: migrateBridge.importState === "applied" ? Theme.ok
                                      : migrateBridge.importState === "failed" ? Theme.rec
                                                                               : Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }

                            Text {
                                width: parent.width
                                visible: migrateBridge.done
                                text: qsTr("This answer is saved; the wizard will not appear again on "
                                           + "launch. Re-run it from View → Settings… → "
                                           + "Migrate from the classic app…")
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontTable
                                lineHeight: Theme.leadingTable
                                lineHeightMode: Text.FixedHeight
                                wrapMode: Text.WordWrap
                            }
                        }
                    }
                }
            }
        }
    }
}
