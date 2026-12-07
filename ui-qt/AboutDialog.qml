import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

// About Ferrous Studio - the one place the shell states what this build is.
//
// Every value here is live data or a documented fact, not a marketing string:
//   * wordmark and product name: brand text, the same "FERROUS" the app bar uses;
//   * version: Qt.application.name / .version, which QML reads straight from
//     QGuiApplication::setApplicationName/Version (main.cpp:161-165; the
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
//   * update state: docs/BETA-RELEASE.md:65 records "no update call;
//     ferrous-update-ffi not staged". Downloads publish SHA-256 hashes in
//     SHA256SUMS and in the release note (docs/BETA-RUNBOOK.md steps 12-13).
//
// This build has no updater and no upload, so the surface has no check button,
// no download control and no progress state. The only action opens the existing
// diagnostics bundle dialog, which builds a local zip the operator shares
// himself. Static content only: no timer, no animation, no GPU pass.
FerrousDialog {
    id: aboutDialog

    implicitWidth: 760
    implicitHeight: 620
    title: qsTr("About Ferrous Studio")
    subtitle: qsTr("Build identity, licence, log location and update state")
    objectName: "aboutDialog"
    footerText: qsTr("GPL-3.0-or-later")

    // Main.qml owns the DiagnosticsDialog instance. About never calls a bridge
    // itself, so opening this dialog cannot start a bundle or touch the engine.
    signal diagnosticsRequested()

    // QGuiApplication::setApplicationVersion("0.2.0") in main.cpp:162. The same
    // value is exposed to QML through Qt.application, so no new bridge property
    // and no duplicated constant are needed. An empty value means the host did
    // not set one: say so instead of showing a plausible-looking number.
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
                    spacing: Theme.space1

                    SectionLabel {
                        text: qsTr("UPDATES")
                    }

                    Text {
                        width: parent.width
                        text: qsTr("This preview build does not check for or install updates.")
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        wrapMode: Text.WordWrap
                        lineHeight: Theme.leadingTable
                        lineHeightMode: Text.FixedHeight
                    }

                    Text {
                        width: parent.width
                        text: qsTr("Release downloads publish SHA-256 hashes in SHA256SUMS "
                                   + "and in the release note. Compare them before running the "
                                   + "installer.")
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
