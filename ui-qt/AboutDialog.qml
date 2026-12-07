import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// About Ferrous Studio - the one place the shell states what this build is.
//
// Every value here is live data or a documented fact, not a marketing string:
//   * wordmark and product name: brand text, the same "FERROUS" the app bar uses;
//   * version: Qt.application.name / .version, which QML reads straight from
//     QGuiApplication::setApplicationName/Version (main.cpp:248-253; the
//     version is the workspace Cargo.toml value compiled in as
//     FERROUS_APP_VERSION, "dev" only when the define is missing). This file
//     hardcodes no beta or version string, and an unset value is reported as
//     missing instead of being invented;
//   * renderer and engine ABI: EngineBridge::renderer / EngineBridge::abiVersion
//     (enginebridge.h:52-54). Both are empty until the engine has started, so
//     the row says "not reported yet" rather than guessing a backend;
//   * licence: Ferrous Studio is GPL-3.0-or-later (LICENSE header,
//     docs/QT-LICENSING.md:4); Qt is LGPLv3 and the notices live in
//     THIRD-PARTY-NOTICES.md beside the exe (docs/BETA-RELEASE.md:531-533);
//   * log path: the engine's documented default,
//     %LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log, overridable with
//     FERROUS_LOG_DIR (enginebridge.h:514-519). This shell has no crash-reporter
//     UI (docs/QT-UI-INVENTORY.md:76,180), so the log is the crash record;
//   * update state: UpdateBridge performs the user-initiated check against the
//     signed update-manifest channel: it fetches update.json and its detached
//     signature (two requests), verifies the Ed25519 signature locally with a
//     public key compiled into the app, and reports. Nothing checks at startup,
//     nothing is downloaded or installed, and a verification or network failure
//     is an error state, never "up to date". Release downloads publish SHA-256
//     hashes in SHA256SUMS and in the release note (docs/BETA-RUNBOOK.md steps 12-13).
//
// The only action outside the update check opens the existing diagnostics
// bundle dialog, which builds a local zip the operator shares himself. No
// timer, no animation, no GPU pass.
FerrousDialog {
    id: aboutDialog

    implicitWidth: 760
    implicitHeight: 620
    title: qsTr("About Ferrous Studio")
    subtitle: qsTr("Build identity, licence, log location and update state")
    objectName: "aboutDialog"
    footerText: qsTr("GPL-3.0-or-later")

    // Main.qml owns the DiagnosticsDialog instance. About never calls the
    // diagnostics or engine bridges itself, so opening this dialog cannot
    // start a bundle or touch the engine; the update check is the one bridge
    // call and it only runs when the user clicks.
    signal diagnosticsRequested()

    // FERROUS_APP_VERSION (CMakeLists.txt:8-14 reads the workspace Cargo.toml;
    // main.cpp sets QGuiApplication::setApplicationVersion, "dev" only when the
    // define is missing). The same value is exposed to QML through
    // Qt.application, so no duplicated constant is needed. An empty value means
    // the host did not set one: say so instead of showing a plausible number.
    function versionText() {
        return Qt.application.version !== "" ? Qt.application.version
                                             : qsTr("version not reported")
    }

    // Renderer and ABI arrive with the engine handshake (EngineBridge clears
    // them on reset). Before that, "not reported yet" is the honest state.
    function factText(value) {
        return value !== undefined && value !== null && String(value).trim() !== ""
               ? String(value) : qsTr("not reported yet")
    }

    function openDialog() {
        open()
        forceActiveFocus()
    }

    // Return accepts the dialog; there is nothing to save, so it only closes.
    // Escape closes through FerrousDialog's closePolicy.
    onAccepted: close()

    // The update check's live status. The result sentence mirrors the egui
    // toasts (app/src/app.rs:800-824); every failure shows the bridge's own
    // reason and is never dressed up as "up to date".
    function updateStatusText() {
        if (updateBridge.state === "checking")
            return qsTr("Checking the update channel for a signed manifest…")
        if (updateBridge.state === "error")
            return updateBridge.reason !== "" ? updateBridge.reason
                                              : qsTr("The check could not be completed.")
        if (updateBridge.state === "available")
            return qsTr("Ferrous Studio %1 is available. You have %2.")
                   .arg(updateBridge.latestVersion)
                   .arg(updateBridge.currentVersion)
        if (updateBridge.state === "upToDate")
            return qsTr("Ferrous Studio %1 is the latest version.")
                   .arg(updateBridge.currentVersion)
        if (updateBridge.lastChecked !== "")
            return qsTr("Last checked %1. Run the check again for the current result.")
                   .arg(updateBridge.lastChecked)
        return qsTr("Not checked yet.")
    }

    function updateStatusColor() {
        if (updateBridge.state === "available")
            return Theme.accent
        if (updateBridge.state === "upToDate")
            return Theme.ok
        if (updateBridge.state === "error")
            return Theme.warn
        return Theme.muted
    }

    // The result is spoken once when it lands; the status line is also a named
    // StaticText, so it is read on navigation. There is no live region in Qt
    // Quick, so Accessible.announce() is the equivalent (StatusBar.qml:30-51).
    Connections {
        target: updateBridge
        enabled: aboutDialog.visible
        function onChanged() {
            if (updateBridge.state === "upToDate" || updateBridge.state === "available"
                    || updateBridge.state === "error")
                updateStatus.announceResult()
        }
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
        font.weight: Font.DemiBold
    }

    // Label/value row. The value is mono so an ABI such as "3" and a renderer
    // string read as data, not prose; wrapping keeps long renderer text inside
    // the dialog instead of eliding the identifying half of the line.
    component FactLine: RowLayout {
        id: fact
        property string label: ""
        property string value: ""

        width: parent.width
        spacing: Theme.space4

        Text {
            Layout.preferredWidth: Theme.scaled(96)
            text: fact.label
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontTable
            elide: Text.ElideRight
        }

        Text {
            Layout.fillWidth: true
            text: fact.value
            color: Theme.text
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontTable
            wrapMode: Text.WordWrap
        }
    }

    footerActions: [
        FerrousButton {
            text: updateBridge.checking ? qsTr("Checking…") : qsTr("Check for updates")
            implicitHeight: Theme.controlMd
            enabled: updateBridge.canCheck
            Accessible.name: qsTr("Check for updates")
            Accessible.description: qsTr("Fetches the signed update manifest and its signature "
                                         + "from the update channel, verifies it on this computer, "
                                         + "and reports. Nothing is downloaded or installed.")
            onClicked: updateBridge.checkNow()
        },
        FerrousButton {
            text: qsTr("Close")
            implicitHeight: Theme.controlMd
            Accessible.name: qsTr("Close About Ferrous Studio")
            onClicked: aboutDialog.close()
        }
    ]

    ScrollView {
        // Static content in a scroll pane, the same recovery/consent pattern as
        // FirstRunDialog: the body cannot fall off a 125-150 % text-size dialog.
        // The pane is its own Tab stop so Page Up/Down and Home/End scroll it
        // rather than a child.
        id: scroll
        anchors.fill: parent
        clip: true
        contentWidth: availableWidth
        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff
        activeFocusOnTab: true
        Accessible.role: Accessible.Pane
        Accessible.name: qsTr("About content")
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

        Item {
            width: scroll.availableWidth
            height: content.height + Theme.space6 * 2

            Column {
                id: content
                x: Theme.space6
                y: Theme.space6
                width: parent.width - Theme.space6 * 2
                spacing: Theme.space5

                // -------------------------------------------------- wordmark
                Column {
                    width: parent.width
                    spacing: Theme.space1

                    Text {
                        text: "FERROUS"
                        color: Theme.text
                        font.family: Theme.displayFont
                        font.pixelSize: Theme.fontDisplay
                        font.weight: Font.Bold
                        font.letterSpacing: 3
                        // Decorative: the product name and the dialog title below
                        // already say "Ferrous Studio" to a screen reader.
                        Accessible.ignored: true
                    }

                    Text {
                        text: qsTr("Ferrous Studio")
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontHeading
                        font.weight: Font.DemiBold
                    }

                    Text {
                        text: qsTr("Version %1 - %2")
                              .arg(aboutDialog.versionText())
                              .arg(Qt.application.name)
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // ---------------------------------------------------- engine
                Column {
                    width: parent.width
                    spacing: Theme.space2

                    SectionLabel {
                        text: qsTr("ENGINE")
                    }

                    FactLine {
                        label: qsTr("Renderer")
                        value: aboutDialog.factText(engineBridge.renderer)
                    }

                    FactLine {
                        label: qsTr("Engine ABI")
                        value: aboutDialog.factText(engineBridge.abiVersion)
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // --------------------------------------------------- licence
                Column {
                    width: parent.width
                    spacing: Theme.space2

                    SectionLabel {
                        text: qsTr("LICENCE")
                    }

                    Text {
                        width: parent.width
                        text: qsTr("Ferrous Studio is free software under the GNU General "
                                   + "Public License, version 3 or later (GPL-3.0-or-later).")
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }

                    Text {
                        width: parent.width
                        text: qsTr("Qt is used under the LGPLv3. The third-party notices "
                                   + "and the Qt and GPL licence texts are in "
                                   + "THIRD-PARTY-NOTICES.md beside ferrous_qt.exe.")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }

                    Text {
                        width: parent.width
                        text: qsTr("The complete corresponding source for this build is at "
                                   + "https://github.com/KelboLive/FerrousStudio . The tag or "
                                   + "commit it was built from is named in "
                                   + "licenses/Ferrous-SOURCE.md beside the application, which "
                                   + "also carries the written offer.")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // ---------------------------------------------- logs / crash
                Column {
                    width: parent.width
                    spacing: Theme.space2

                    SectionLabel {
                        text: qsTr("LOGS AND CRASHES")
                    }

                    Text {
                        width: parent.width
                        text: "%LOCALAPPDATA%\\Ferrous\\logs\\ferrous-studio.log"
                        color: Theme.text
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WrapAnywhere
                    }

                    Text {
                        width: parent.width
                        text: qsTr("The engine writes its rotating log there; FERROUS_LOG_DIR "
                                   + "overrides the folder. This shell has no crash reporter, "
                                   + "so the log is what a bug report needs.")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }

                    FerrousButton {
                        text: qsTr("Open diagnostics…")
                        compact: true
                        Accessible.name: qsTr("Open the diagnostics bundle dialog")
                        Accessible.description: qsTr("Preview a local support bundle that "
                                                     + "includes the engine log. Nothing is uploaded.")
                        onClicked: aboutDialog.diagnosticsRequested()
                    }
                }

                Rectangle {
                    width: parent.width
                    height: Theme.dividerWidth
                    color: Theme.lineSoft
                }

                // --------------------------------------------------- updates
                Column {
                    width: parent.width
                    spacing: Theme.space2

                    SectionLabel {
                        text: qsTr("UPDATES")
                    }

                    // The live status: the result, or the exact reason the check
                    // was blocked. A failed request is an error state, never an
                    // invented "up to date" (UpdateBridge never fakes a result).
                    Text {
                        id: updateStatus
                        width: parent.width
                        text: aboutDialog.updateStatusText()
                        color: aboutDialog.updateStatusColor()
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                        Accessible.role: Accessible.StaticText
                        Accessible.name: text

                        // Accessible is attached to this Text, so the announcement
                        // has a real target.
                        function announceResult() {
                            Accessible.announce(text, Accessible.Polite)
                        }
                    }

                    FactLine {
                        visible: updateBridge.latestVersion !== ""
                        label: qsTr("Latest release")
                        value: updateBridge.latestVersion
                    }

                    Text {
                        width: parent.width
                        visible: updateBridge.state === "available"
                                 && updateBridge.releaseName !== ""
                        text: updateBridge.releaseName
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                    }

                    // Plain text on purpose: release notes are markdown, and a
                    // tag or a link must render literally, not as rich text.
                    Text {
                        width: parent.width
                        visible: updateBridge.state === "available"
                                 && updateBridge.releaseNotes !== ""
                        text: updateBridge.releaseNotes
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        textFormat: Text.PlainText
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }

                    Text {
                        width: parent.width
                        text: qsTr("The check runs only when you ask; nothing runs at startup. It "
                                   + "fetches the channel's manifest and signature, verifies the "
                                   + "signature with a key built into this app, and shows only what "
                                   + "the signed manifest says.")
                        color: Theme.faint
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontMeta
                        wrapMode: Text.WordWrap
                    }

                    FerrousButton {
                        visible: updateBridge.canOpenRelease
                        text: qsTr("Open release page")
                        compact: true
                        Accessible.name: qsTr("Open the release notes page")
                        Accessible.description: qsTr("Opens the signed manifest's notes page in "
                                                     + "your browser. Nothing is downloaded or installed.")
                        onClicked: updateBridge.openReleasePage()
                    }

                    Text {
                        width: parent.width
                        text: qsTr("The check fetches update.json and update.json.sig from the "
                                   + "update channel: two requests, carrying this build's version "
                                   + "and nothing else — no account, machine or scene data. The "
                                   + "Ed25519 signature is checked on this computer against a public "
                                   + "key built into the app before any result is shown, so an "
                                   + "edited manifest or one signed with another key is reported as "
                                   + "an error; the line above names the cause. An error means the "
                                   + "channel could not be reached, or its manifest was refused "
                                   + "before anything was shown. Nothing is downloaded or installed. "
                                   + "Release downloads publish SHA-256 hashes in SHA256SUMS and "
                                   + "in the release note; compare them before running the installer.")
                        color: Theme.muted
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }
                }
            }
        }
    }
}
