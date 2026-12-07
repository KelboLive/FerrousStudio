import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window
import QtCore
import QtQml.Models
import com.kdab.dockwidgets 2.0 as KDDW

// Ferrous Studio Qt shell — connected vertical slice with KDDockWidgets.
//
// Layout: 54 px toolbar / KDDW docking area (Scenes left, Preview centre,
// Controls right, Mixer bottom, Stats + Performance placeholders) / 26 px
// status bar. The Preview dock hosts the production shared-texture QSG preview
// (TextureItem) by default; the native child-HWND preview (PreviewController)
// remains a diagnostic fallback.
//
// KDDW panel ids are the stable manifest used by docklayoutcontroller.*:
//   scenes, sources, preview, controls, properties, mixer, stats, performance,
//   browser, soundboard, tiktok, tiktok-chat, vst3, filters, multiview, vertical
//
// The Browser dock (Custom Browser Dock in the egui app) is a WebView2 child
// HWND over browserArea. It is declared but closed in the default layout and
// opened from View → Browser. The native page composites above QML, so the
// airspace guard (`browserBridge.covered`) hides it while an in-scene overlay
// covers the dock.
//
// The Soundboard dock is also closed by default (the egui presets do not include
// it) and opens from View → Soundboard. Its audio backend is a follow-up:
// padTriggered/padReleased/stopAllRequested update the status bar and
// padAdded/padRemoved/padPatched persist the pad model through
// soundboardStore (temp JSON, or <verify-dir>/soundboard-pads.json).
//
// The TikTok LIVE and TikTok LIVE Chat docks are closed by default as well and
// open from View. They talk to the headless service through `tiktokBridge`
// (ferrous_tiktok_ffi.dll); tiktok.json is persisted beside the layout fixture
// in evidence runs, never in the user profile.
ApplicationWindow {
    id: root

    // Default size fits the screen's *logical* available area. A 1366x768
    // laptop at 125 % only has 1092x614 logical px, which used to be smaller
    // than the old 1100x700 minimum. Screen.* is already device independent in
    // Qt 6, so there is no second /devicePixelRatio here.
    // Neither the default size nor the floor may exceed the work area (docs/A11Y-GAPS.md §4):
    // the old 520 px height floor was taller than the 911x512 area of a 1366x768 panel at 150 %,
    // so the status bar fell off the screen. At 100 % text on every screen that fits the old
    // sizes the numbers are unchanged (1440x860 default, 1100x700 floor); the floors grow with
    // the Windows text size (Theme.scaled) but are always held 16 px inside the work area.
    function windowGeometry(workW, workH, textScale) {
        const sc = function (px) { return Math.round(px * textScale) }
        const minW = Math.min(workW - 16, Math.max(sc(720), Math.min(1100, workW - 32)))
        const minH = Math.min(workH - 16, Math.max(sc(480), Math.min(700, workH - 32)))
        return {
            width: Math.max(minW, Math.min(1440, Math.max(Math.min(800, workW - 16), workW - 80))),
            height: Math.max(minH, Math.min(860, Math.max(Math.min(520, workH - 16), workH - 80))),
            minWidth: minW,
            minHeight: minH
        }
    }
    readonly property var windowBox: windowGeometry(Screen.desktopAvailableWidth,
                                                    Screen.desktopAvailableHeight, Theme.textScale)
    // --window-size reads the context property directly: this binding is created
    // before the root's own startupWidth/Height properties below.
    width: typeof startupWindowWidth === "number" && startupWindowWidth > 0
           ? startupWindowWidth : windowBox.width
    height: typeof startupWindowHeight === "number" && startupWindowHeight > 0
            ? startupWindowHeight : windowBox.height
    minimumWidth: windowBox.minWidth
    minimumHeight: windowBox.minHeight
    visible: true
    title: "Ferrous Studio - Qt Shell"
    color: Theme.bg

    // Close-to-tray is opt-in and persisted by TrayController (default off).
    // While it is on and the notification area exists, Alt+F4 / the close key
    // hides the window and the tray keeps the app alive; otherwise the event is
    // not touched and closing behaves exactly as before.
    onClosing: function (close) {
        if (typeof trayBridge !== "undefined" && trayBridge.available
                && trayBridge.closeToTray) {
            close.accepted = false
            root.hide()
            trayBridge.noteHiddenToTray()
        }
    }

    // Appearance is a shell preference, not engine state: the three themes and the glass level
    // survive a restart in the shell's own QSettings store. Verify/bench runs set themes for
    // screenshots, so they must not write the operator's preference (and do not read it either,
    // which keeps those runs deterministic).
    readonly property bool persistAppearance: !verifyMode && !benchMode
    // Evidence overrides (--theme / --window-size). They apply to this run only: the
    // appearance store is neither read (when a theme is given) nor written back.
    readonly property string themeOverride: typeof startupTheme === "string" ? startupTheme : ""
    readonly property int startupWidth: typeof startupWindowWidth === "number" ? startupWindowWidth : 0
    readonly property int startupHeight: typeof startupWindowHeight === "number" ? startupWindowHeight : 0
    Settings {
        id: appearance
        category: "appearance"
        property int themeStyle: Theme.Style.Graphite
        property int glassLevel: 2
    }
    QtObject {
        Component.onCompleted: {
            if (root.themeOverride !== "") {
                Theme.setStyleByName(root.themeOverride)
            } else if (root.persistAppearance) {
                Theme.style = appearance.themeStyle
                Theme.glassLevel = appearance.glassLevel
            }
        }
    }
    Connections {
        target: Theme
        enabled: root.persistAppearance && root.themeOverride === ""
        function onStyleChanged() { appearance.themeStyle = Theme.style }
        function onGlassLevelChanged() { appearance.glassLevel = Theme.glassLevel }
    }

    // KDDW's stock QtQuick title bars/tabs are palette-driven. Keep the dock
    // chrome in the active Ferrous palette without replacing KDDW's components.
    palette.window: Theme.chrome
    palette.windowText: Theme.text
    palette.base: Theme.panelFill
    palette.alternateBase: Theme.surface
    palette.text: Theme.text
    palette.button: Theme.surface
    palette.buttonText: Theme.text
    palette.highlight: Theme.accent
    palette.highlightedText: Theme.accentInk
    palette.toolTipBase: Theme.surface
    palette.toolTipText: Theme.text
    palette.placeholderText: Theme.faint

    property string sceneName: "Main Scene"
    property int framesThisSecond: 0
    property real measuredFps: 0
    // ---- Evidence run control -------------------------------------------------------------
    // Two tiers, because the full suite is ~12 minutes and every lane was paying it twice:
    //
    //   full    `--verify`                                   every case, the release evidence
    //   smoke   `--verify-smoke --verify-from A --verify-to B`  cases 0..N then A..B
    //
    // `--verify-smoke [N]` runs the boot prelude 0..N first (default 2: the engine is up and the
    // shared-texture preview delivered a frame), so a lane's cases start from a shell that is
    // actually alive. With no range it is a boot-only smoke. `--verify-from`/`--verify-to` also
    // work without `--verify-smoke`, which gives "the first B cases" for bisecting a regression.
    property int verifyFrom: {
        const args = Qt.application.arguments
        const i = args.indexOf("--verify-from")
        return (i >= 0 && i + 1 < args.length) ? Number(args[i + 1]) : 0
    }
    property int verifyTo: {
        const args = Qt.application.arguments
        const i = args.indexOf("--verify-to")
        return (i >= 0 && i + 1 < args.length) ? Number(args[i + 1]) : 0
    }
    // `--settings <file>`: apply a settings document at startup, merged over whatever the engine

    // currently has. Used by the soak and by evidence runs to select an encoder deterministically;

    // the Settings dialog goes through exactly the same applySettingsAsync call.

    readonly property string settingsSeedPath: {

        const args = Qt.application.arguments

        const i = args.indexOf("--settings")

        return (i >= 0 && i + 1 < args.length) ? String(args[i + 1]) : ""

    }

    property bool settingsSeedApplied: false



    // The seed document is read in main.cpp (`--settings <file>`) and arrives as settingsSeedJson:
    // Qt 6 blocks file:// XMLHttpRequest without QML_XHR_ALLOW_FILE_READ, and a security switch is the
    // wrong price for a test flag.
    function applySeedText(text) {
        var base = {}
        try { base = JSON.parse(engineBridge.settingsJson()) } catch (e) { base = {} }
        var seed = {}
        try { seed = JSON.parse(text) } catch (e) {
            console.warn("[settings] seed is not JSON:", e)
            return false
        }
        function mergeInto(target, patch) {
            for (const key in patch) {
                if (patch[key] !== null && typeof patch[key] === "object"
                        && !Array.isArray(patch[key])
                        && target[key] !== null && typeof target[key] === "object") {
                    mergeInto(target[key], patch[key])
                } else {
                    target[key] = patch[key]
                }
            }
            return target
        }
        const merged = mergeInto(base, seed)
        console.log("[settings] seed merged record.encoder="
                    + (merged.record !== undefined && merged.record.encoder !== undefined
                       ? merged.record.encoder.encoder : "?")
                    + " same_as_stream="
                    + (merged.record !== undefined ? merged.record.same_as_stream : "?")
                    + " bytes=" + JSON.stringify(merged).length)
        engineBridge.applySettingsAsync(JSON.stringify(merged))
        return true
    }

    function seedSettings() {
        if (root.settingsSeedPath === "" || root.settingsSeedApplied || !engineBridge.ready)
            return
        root.settingsSeedApplied = true
        const text = (typeof settingsSeedJson === "undefined") ? "" : settingsSeedJson
        if (text === "") {
            console.warn("[settings] --settings given but the document is empty")
            return
        }
        if (root.applySeedText(text))
            console.log("[settings] seeded from", root.settingsSeedPath)
    }
    Connections {

        target: engineBridge

        function onStatusChanged() { root.seedSettings() }

    }

    // Covers the race where the engine signalled ready before this document finished loading. Only
    // runs when --settings was passed, and stops the moment the seed is applied.
    Timer {
        interval: 400
        repeat: true
        running: root.settingsSeedPath !== "" && !root.settingsSeedApplied
        onTriggered: root.seedSettings()
    }

    property bool verifySmoke: Qt.application.arguments.indexOf("--verify-smoke") >= 0
    property int verifyPreludeEnd: {
        const args = Qt.application.arguments
        const i = args.indexOf("--verify-smoke")
        if (i < 0)
            return 0
        const next = (i + 1 < args.length) ? args[i + 1] : ""
        return /^\d+$/.test(next) ? Number(next) : 2
    }
    property int verifyStep: verifySmoke ? 0 : verifyFrom
    property bool verifyJumped: false
    property int verifyFailures: 0
    // Per-case scratch for the component-migration evidence (case 350 onward): a case stashes a
    // control reference and the next case asserts on it. The migration merge dropped this line
    // along with the VerifyAudit instance, which turned every audit case into a TypeError and the
    // run into a watchdog abort.
    property var verifyMig: ({})
    // Layout-restore evidence. Both were assigned without being declared, so the comparisons were
    // undefined === undefined and could never fail.
    property string verifyDockSignatureBefore: ""
    property int verifySceneCountBeforeMigrationRerun: 0
    // Ticks the timer actually spent in a case body (a wait loop re-enters its own case).
    property int verifyTicks: 0
    property double verifyStartedAt: 0
    property double verifyLastProgress: 0
    property int verifyWaitTicks: 0
    // Scene-group cases (396..): ids and snapshots carried between steps.
    property var verifyGrp: ({})
    // Accessibility pass cases (416..): ids and snapshots carried between steps.
    property var verifyA11y: ({})

    // Stops the evidence run with a machine-readable line and a real exit code, so a script (or
    // an agent) can gate on the process instead of reading the log for booleans. Cases that
    // predate this call `Qt.quit()` directly, which is why the full run still exits 0: only smoke
    // lanes have a verdict, and the full suite's evidence is the log plus the screenshots.
    // Layout evidence helpers, called by the dock-migration cases. The layout merge (8dfdb20)
    // kept the call sites and dropped these three definitions, so every call was a TypeError and
    // those cases could never assert. Restored verbatim from 2f38449.
    function dockSignature() {
        const report = JSON.parse(dockLayout.panelReport())
        var panels = []
        for (var i = 0; i < report.panels.length; ++i) {
            const p = report.panels[i]
            var rect = ""
            if (p.floatingRect !== undefined && p.floatingRect !== null)
                rect = [Math.round(p.floatingRect.x / 32),
                        Math.round(p.floatingRect.y / 32),
                        Math.round(p.floatingRect.width / 32),
                        Math.round(p.floatingRect.height / 32)].join(",")
            panels.push(p.name + ":" + p.open + ":" + p.floating + ":" + rect)
        }
        var groups = []
        for (var g = 0; g < report.groups.length; ++g) {
            if (report.groups[g].docks.length > 0)
                groups.push(report.groups[g].docks.slice().sort().join(","))
        }
        groups.sort()
        return panels.join("|") + "||" + groups.join("|")
    }

    function dockGroupOf(name) {
        const report = JSON.parse(dockLayout.panelReport())
        for (var i = 0; i < report.panels.length; ++i) {
            if (report.panels[i].name === name)
                return report.panels[i].tabGroup.slice().sort().join(",")
        }
        return ""
    }

    function dockPanelState(name) {
        const report = JSON.parse(dockLayout.panelReport())
        for (var i = 0; i < report.panels.length; ++i) {
            if (report.panels[i].name === name)
                return report.panels[i]
        }
        return null
    }

    // Mirrors of the toast stack (ToastHost) for the airspace guards and --verify: the latest
    // toast's text, and whether it is a warning. Written by nobody else.
    readonly property string toastText: toasts.latestText
    readonly property bool toastError: toasts.latestWarn
    // Developer chrome is behind this flag (C14/C15): the status-bar run-on,
    // the engine version/detail strings, the fps chip and the review-only
    // fixtures. Off by default; --verify forces it on so the evidence screens
    // still carry the old detail, and View → Diagnostics overlay toggles it.
    property bool diagnosticsMode: verifyMode
    // Source selected in SourcesPanel and edited by PropertiesPanel.
    property real selectedSourceId: -1
    // --verify evidence overlay: the collection JSON written to the verify dir.
    property bool collectionEvidenceVisible: false
    // --verify: a Test Pattern source is added through the FFI so the engine
    // shared preview has moving content before the first texture screenshot.
    property bool verifyColorAdded: false
    // --verify generation-change evidence: apply a 1280x720 video size through
    // the async settings path, which recreates the engine compositor/ring.
    property bool verifyGenerationApplied: false
    property var verifyGenerationBefore: 0
    // --verify Controls/Mixer evidence: replay pending state + a fader write
    // round-tripped through the engine's own state document.
    property bool verifyReplayStarted: false
    property string verifyMixerId: ""
    property real verifyMixerBefore: 0
    // --verify projector output: the window slot opened in the multiview case (>= 0 while open).
    property int verifyProjectorSlot: -1
    property int verifyProjectorSlot2: -1
    property real verifyCanvasId: -1
    property real verifyCanvasX: 0
    property real verifyCanvasY: 0
    property real verifyCanvasScaleX: 1
    property real verifyCanvasScaleY: 1
    property real verifySourceProjectorId: 0
    property bool verifySoloBefore: false
    property real verifyMasterBefore: 0
    property string verifyDeviceBefore: ""
    property bool verifyStreamRejected: false
    // --verify Settings window: preset round-trip names/values (never a secret).
    property string verifyPresetName: ""
    property var verifyPresetFps: 30
    property var verifyBaseFps: 60
    // --verify OBS import: scene count before the preview (must not change).
    property int verifyScenesBefore: 0
    property bool verifyObsImportStarted: false
    property bool verifyPreflightStarted: false
    // --verify media gate: the deliberately missing FFmpeg path applied through
    // the same Settings document/apply path the UI uses, and the check id the
    // next result must advance past.
    property string verifyMediaBadPath: ""
    property int verifyMediaCheckBefore: 0
    // --verify GPU reset (M2 stage 5): the epoch the synthetic stats documents
    // advance from and the generation the consumer is told it re-opened.
    property int verifyGpuEpoch: 1
    property var verifyGpuGenerationBefore: 0
    property int verifyGpuPhase: 0
    // --verify first-run migration: engine scene count and names before the
    // dialog is opened, so "nothing changes until Import" is provable.
    property int verifyMigrateScenesBefore: 0
    property string verifyMigrateNamesBefore: ""
    // --verify global hotkeys: ids posted through WM_HOTKEY, and the scene
    // before the synthetic dispatch so the switch is provable.
    property int verifyHotkeyId: 0
    property int verifyHotkeyReplayId: 0
    property string verifyHotkeySceneBefore: ""
    // --verify hotkey editor: the engine hotkeys array before the Apply test,
    // the chord captured through the editor path, and the Apply sub-step.
    property string verifyHotkeyOriginal: ""
    property string verifyHotkeyCaptured: ""
    property int verifyHotkeyApplyPhase: 0
    property int verifyHotkeyApplyId: 0
    // --verify vertical canvas: the scene item whose placement is moved/applied.
    property real verifyVerticalId: 0
    // --verify remote control: the port the server bound on port 0, so the
    // stop/rebind evidence proves the old listener released it.
    property int verifyRemotePort: 0
    property bool verifyRemoteSceneAdded: false
    property int verifyRemoteWaits: 0
    // --verify source editor: fixture payloads and the item under test.
    property string verifyDisplaySourceB: ""
    property string verifyWindowSource1: ""
    property string verifyWindowSource2: ""
    property string verifyCameraSourceA: ""
    property string verifyCameraSourceB: ""
    property real verifyFixtureSourceId: 0
    property int verifyMissingTicks: 0
    property bool verifyMissingShown: false
    property int verifyFixtureSceneIndex: -1
    property real verifyMissingCameraId: 0
    property bool verifyPickerOpened: false
    // --verify OBS plugin sources: the created item, its type, and the fixture ids.
    property real verifyObsSourceId: 0
    property string verifyObsTypeSourceText: ""
    property int verifyObsTicks: 0
    property int verifyObsRetryCode: -99
    property string verifyObsFixtureTree: ""
    property string verifyObsFixtureAfterClick: ""
    // false = shared texture + QSG item (default); true = child-HWND fallback.
    property bool nativeFallback: false
    // View → Browser reflects the Browser dock's KDDW open state.
    readonly property bool browserOpen: browserDw.isOpen
    // View → Soundboard reflects the Soundboard dock's KDDW open state.
    readonly property bool soundboardOpen: soundboardDw.isOpen
    // View → TikTok LIVE / TikTok LIVE Chat reflect the docks' open state.
    readonly property bool tiktokOpen: tiktokDw.isOpen
    readonly property bool tiktokChatOpen: tiktokChatDw.isOpen
    readonly property bool vst3Open: vst3Dw.isOpen
    readonly property bool filtersOpen: filtersDw.isOpen
    readonly property bool multiviewOpen: multiviewDw.isOpen
    // View → Vertical canvas reflects the Vertical dock's KDDW open state.
    readonly property bool verticalOpen: verticalDw.isOpen
    // View → Ferrous Link reflects the Link dock's KDDW open state.
    readonly property bool linkOpen: linkDw.isOpen
    property bool viewMenuOpen: false

    // Native WebView2 airspace guard: in-scene QML cannot draw over the child
    // HWND, so hide the page while a root-level overlay, the View menu, or an
    // Item popup overlaps the Browser dock. Native popup windows (Menu/Dialog)
    // are separate HWNDs; the guard is conservative here.
    Binding {
        target: browserBridge
        property: "covered"
        value: root.collectionEvidenceVisible
               || root.toastText !== ""
               || root.viewMenuOpen
               || toolbar.appearanceOpen
               || commandPalette.opened
               || previewPanel.overlayItemOpen
               || setupDialog.visible
               || settingsDialog.visible
               || obsImportDialog.visible
               || preflightDialog.visible
               || diagnosticsDialog.visible
               || aboutDialog.visible
               || firstRunDialog.visible
               || sourcePropertiesDialog.visible
               || filtersDialog.visible
    }

    // The VST3 editor is a native child HWND over `vst3Panel.editorItem`, so it
    // has the same airspace rule as the browser: hide it while a root-level
    // in-scene overlay or the View menu is open. Native popups (QML Menu/Dialog
    // on the default window path) are separate HWNDs and may overlap normally.
    Binding {
        target: vst3Bridge
        property: "editorCovered"
        value: root.collectionEvidenceVisible
               || root.toastText !== ""
               || root.viewMenuOpen
               || toolbar.appearanceOpen
               || commandPalette.opened
               || previewPanel.overlayItemOpen
               || setupDialog.visible
               || settingsDialog.visible
               || obsImportDialog.visible
               || preflightDialog.visible
               || diagnosticsDialog.visible
               || aboutDialog.visible
               || firstRunDialog.visible
               || sourcePropertiesDialog.visible
               || filtersDialog.visible
    }

    // GPU budget: the engine composes and publishes a preview only while a window shows it. KDDW
    // reports a closed dock and a non-current tab as `visible: false`, which is exactly "not on
    // screen". This withdraws the shared ring instead of leaving it requested forever.
    Binding {
        target: sharedPreview
        property: "paneVisible"
        // KDDW reports a dock as not-visible while it is being re-parented into the dock area, so
        // without `when:` this pushes false and back during construction, before the engine has a
        // ring. Only trust it once the startup sequence has settled on a layout.
        when: root.layoutReady
        // The panel item, not the dock: KDDW keeps a closed dock's item `visible` until the window is
        // hidden, while the guest panel inside it reports false for both a closed dock and a
        // non-current tab (the same signal Stats/Mixer sample on). Binding the dock is why the ring
        // stayed requested with the pane closed and the GPU sat at ~80 %.
        value: previewPanel.visible && !previewPanel.verticalCanvas
               && root.visible && root.visibility !== Window.Minimized
    }

    // Vertical dock: same demand signal as the Preview pane, for the same reason. The vertical
    // shared ring is a request, and a requested ring keeps the vertical canvas composing, so only a
    // visible dock (KDDW reports a closed dock and a non-current tab as `visible: false`) in a
    // non-minimised window may ask for it.
    Binding {
        target: verticalPreview
        property: "paneVisible"
        when: root.layoutReady
        value: (verticalPanel.visible
                || (previewPanel.visible
                    && (previewPanel.verticalCanvas || previewPanel.pvwRingWanted)))
               && root.visible && root.visibility !== Window.Minimized
    }

    // Studio mode's preview pane: same demand rule, for the engine's "preview" shared target. The
    // pane only exists while studio mode is on (the engine owns that state) and the Preview dock
    // shows it; nothing requests the ring for a hidden dock.
    Binding {
        target: studioBridge
        property: "paneVisible"
        when: root.layoutReady
        value: previewPanel.visible && previewPanel.studioPaneVisible
               && root.visible && root.visibility !== Window.Minimized
    }

    // Filters A/B demand (FILTERS-AB §10.7): **this is the only writer** of the comparison's
    // on-screen answer. The panel keeps its toggle; it no longer reports its own visibility, so
    // the panel's `visible` (a closed dock and a non-current tab both report false) is read here,
    // the window terms cover minimise/hide — the ring item checks them too, but only a withdrawn
    // request stops the engine composing and the 4 Hz poll — and studio mode's pane owns the
    // `preview` target, so the A/B withdraws instead of holding a ring for a picture it cannot
    // show (the engine's status says so as a fallback).
    readonly property bool filterAbOnScreen:
        filtersPanel.visible && root.visible && root.visibility !== Window.Minimized
        && !(previewPanel.visible && previewPanel.studioPaneVisible)
    onFilterAbOnScreenChanged: {
        filtersBridge.setPreviewPaneVisible(filterAbOnScreen)
        // `false` withdrew the request; `true` re-arms it from the panel's toggle (minimise and
        // restore, leaving studio mode) — the toggle itself is never touched here.
        if (filterAbOnScreen)
            filtersPanel.rearmCompare()
    }

    onNativeFallbackChanged: {
        sharedPreview.enabled = !nativeFallback
        previewBridge.enabled = nativeFallback
    }

    // Meter policy: MixerBridge reads ferrous_audio_snapshot from one timer at
    // 30 Hz while this window is active and 10 Hz otherwise.
    onActiveChanged: mixerBridge.setWindowActive(active)

    // Stats/Performance sampling follows the panels' effective visibility.
    // KDDW hosts dock guests in a StackLayout, so a non-current tab and a closed
    // dock both report `visible: false`; the 250 ms poll and the engine's 1 Hz
    // system sampler stop when the last of the two is hidden.
    function updateStatsVisibility() {
        statsBridge.setDockVisible("stats", statsPanel.visible)
        statsBridge.setDockVisible("performance", performancePanel.visible)
        statsBridge.setDockVisible("link", linkPanel.visible)
        // The mixer meters are a 30 Hz FFI poll; they stop when the dock is off screen or the window
        // is minimised (panel.visible alone does not cover a minimised window).
        mixerBridge.setDockVisible(mixerPanel.visible
                                   && root.visibility !== Window.Minimized)
        // TikTok builds an FFI handle and a Tokio runtime; start it when the dock is first shown.
        // `layoutReady` matters: before the layout applies, KDDW reports a tab as visible, which
        // would start the service on every launch for a dock the user never opens.
        if (root.layoutReady && tiktokPanel.visible)
            tiktokBridge.ensureStarted()
    }

    Connections {
        target: statsPanel
        function onVisibleChanged() { root.updateStatsVisibility() }
    }

    Connections {
        target: performancePanel
        function onVisibleChanged() { root.updateStatsVisibility() }
    }

    Connections {
        target: mixerPanel
        function onVisibleChanged() { root.updateStatsVisibility() }
    }

    Connections {
        target: tiktokPanel
        function onVisibleChanged() { root.updateStatsVisibility() }
    }

    onVisibilityChanged: root.updateStatsVisibility()

    Connections {
        target: linkPanel
        function onVisibleChanged() { root.updateStatsVisibility() }
    }

    // ---------------------------------------------------------------- default
    // Built once at startup, then captured by the C++ adapter as the fallback
    // layout. Restore failures roll back to this projection.
    function buildDefaultLayout() {
        // The approved composition (docs/mockups/ui-studio-v4.html):
        //   Scenes 176 | Sources 226 | Preview | Stats 186
        //   Audio band full width along the bottom.
        // The pre-mockup default was Scenes/Sources stacked in a 250 px column,
        // Controls 340 on the right and Mixer + Performance sharing the bottom;
        // that is not the approved window. Controls stays a closed tab in the
        // Stats group (View → Controls reopens it) and the app bar carries the
        // REC tally, so the main window keeps the mockup's four columns.
        dockArea.addDockWidget(previewDw, KDDW.KDDockWidgets.Location_OnRight);
        dockArea.addDockWidget(scenesDw, KDDW.KDDockWidgets.Location_OnLeft, previewDw,
                               Qt.size(176, 0));
        dockArea.addDockWidget(sourcesDw, KDDW.KDDockWidgets.Location_OnRight, scenesDw,
                               Qt.size(226, 0));
        dockArea.addDockWidget(statsDw, KDDW.KDDockWidgets.Location_OnRight, previewDw,
                               Qt.size(186, 0));

        // Controls is the mockup's separate surface, not a permanent column.
        statsDw.addDockWidgetAsTab(controlsDw);
        // Properties and Filters are dialogs, not docks (UI-REFRESH §12.2): each
        // edits one selected source, so a permanent column was a cost for a
        // sometimes action. The column they held goes to the preview. Both docks
        // stay registered as closed tabs in the Controls group so View → Filters
        // dock, saved layouts and the --verify cases keep a real place to
        // reopen them; the dialogs are the user path (openSourceProperties /
        // openSourceFilters).
        controlsDw.addDockWidgetAsTab(propertiesDw);
        propertiesDw.close();
        controlsDw.addDockWidgetAsTab(filtersDw);
        filtersDw.close();
        // VST3 was the Properties group's second tab. With Properties closed it
        // joins the same closed-tab row and opens from View → VST3 plugin dock.
        controlsDw.addDockWidgetAsTab(vst3Dw);
        vst3Dw.close();
        // Browser lives as a closed tab in the Controls group: out of the
        // default layout, but reopening from View restores it in place.
        controlsDw.addDockWidgetAsTab(browserDw);
        browserDw.close();
        // TikTok LIVE is a closed tab beside Browser in the same group.
        controlsDw.addDockWidgetAsTab(tiktokDw);
        tiktokDw.close();
        controlsDw.close();

        statsDw.addDockWidgetAsTab(performanceDw);
        // The mockup's Stats column is one surface; a visible Performance tab
        // added KDDW's 28 px tab strip and pushed the body down. Keep
        // Performance as a closed tab (View -> Performance reopens it).
        performanceDw.close();
        // Ferrous Link (senders + receiver quality) is the third tab in the
        // Stats group and closed by default; View → Ferrous Link reopens it.
        statsDw.addDockWidgetAsTab(linkDw);
        linkDw.close();
        // Soundboard (egui View → Docks) is out of the default layout. Declaring
        // it as a closed tab in the Stats group gives View → Soundboard a
        // place to reopen it, matching the Browser pattern.
        statsDw.addDockWidgetAsTab(soundboardDw);
        soundboardDw.close();
        // TikTok LIVE Chat sits with Soundboard in the Stats group.
        statsDw.addDockWidgetAsTab(tiktokChatDw);
        tiktokChatDw.close();
        // Multiview/projector configuration is out of the default layout too.
        // The P1-6 renderer does not exist yet, so the dock edits and previews
        // geometry only; View → Multiview / projectors dock reopens it.
        statsDw.addDockWidgetAsTab(multiviewDw);
        multiviewDw.close();
        // Vertical canvas editor: closed by default, beside Multiview in the
        // Stats group. It edits the scene's `vertical` placements and
        // previews them schematically; View → Vertical canvas reopens it.
        statsDw.addDockWidgetAsTab(verticalDw);
        verticalDw.close();

        // Stats, not the Performance tab, is the visible right column.
        statsDw.setAsCurrentTab();

        // The audio band spans the whole window, under every column, at the
        // mockup's 182 px (fitDefaultColumns holds that size after layout).
        dockArea.addDockWidget(mixerDw, KDDW.KDDockWidgets.Location_OnBottom, null,
                               Qt.size(0, 182));
    }

    // ------------------------------------------------- Properties / Filters dialogs
    // Properties and Filters are dialogs, not docks (UI-REFRESH §12.2). Each edits
    // one selected source, so a permanent column was a cost for a sometimes action;
    // the freed column belongs to the preview. Every engine read and write still
    // goes through the panels/bridges the docks use, so there is one source of
    // truth per feature.
    //
    // `sourceId` defaults to the current selection. `createKind` (optional) opens
    // the Properties dialog in SourceEditor's Add Source mode: the Add Source menu
    // stages a pick-first kind here instead of in the (now closed) Properties dock.
    function openSourceProperties(sourceId, createKind) {
        const id = Number(sourceId)
        if (id > 0)
            root.selectedSourceId = id
        // Open first: SourceEditor.beginCreate can raise its own SourcePicker, and
        // a picker opened before the dialog would end up underneath it.
        sourcePropertiesDialog.open()
        if (createKind !== undefined && createKind !== null && String(createKind) !== "") {
            // A previous draft never leaks into the next Add Source.
            propsEditor.createKind = ""
            propsEditor.beginCreate(String(createKind))
        }
        return true
    }

    // FiltersDialog gets FiltersBridge::rows/kindGroups verbatim; every edit is an
    // intent back into the bridge (whose local chain is already staged). The dialog
    // shows one chain, so the media stays the bridge's current choice.
    function openSourceFilters(sourceId) {
        const id = Number(sourceId)
        if (!(id > 0))
            return false
        root.selectedSourceId = id
        if (Number(filtersBridge.sourceId) !== id)
            filtersBridge.setSourceId(id)
        filtersDialog.open()
        return true
    }

    // The dialog's Reset has no bridge verb: reset each staged param to its schema
    // default through setParam, the same call a manual edit uses.
    function resetFilterParams(index) {
        const list = filtersBridge.rows
        if (index < 0 || index >= list.length)
            return
        const params = list[index].params
        if (params === undefined || params === null)
            return
        for (let i = 0; i < params.length; ++i)
            filtersBridge.setParam(index, String(params[i].id), params[i].default)
    }

    // KDDW can collapse a column or the bottom band to the guest's minimum.
    // Measure after the first layout and nudge the neighbouring split so the
    // approved 176 px Scenes, 226 px Sources, 186 px Stats columns and 182 px
    // audio band hold. resizeInLayout works like QRect::adjust: positive grows
    // that edge outward.
    //
    // Scenes grows from its own right edge: in the nested tree Sources is the
    // left-most widget of its sub-layout, so a left-edge resize on Sources is
    // ignored ("already left-most"). Growing Scenes steals from Sources, so
    // Sources' own right edge is grown back afterwards, taking the space from
    // the preview.
    function fitDefaultColumns() {
        const scenes = dockLayout.panelWidth("scenes")
        if (scenes > 0 && scenes < 176)
            dockLayout.resizePanel("scenes", 0, 0, 176 - scenes, 0)
        const sources = dockLayout.panelWidth("sources")
        if (sources > 0 && sources < 226)
            dockLayout.resizePanel("sources", 0, 0, 226 - sources, 0)
        const stats = dockLayout.panelWidth("stats")
        if (stats > 0 && stats < 186)
            dockLayout.resizePanel("preview", 0, 0, stats - 186, 0)
        // The band target is KDDW's layout height, the same number the initial
        // Qt.size(0, 182) sets: that height already carries the group chrome,
        // and 182 is the slice of the window the mockup gives the band.
        // resizeInLayout's `top` is inverted for this dock (measured: -32
        // shrank a 182 px band to 150), so the delta is target - current.
        const band = dockLayout.panelHeight("mixer")
        if (band > 0 && Math.abs(band - 182) > 2)
            dockLayout.resizePanel("mixer", 0, 182 - band, 0, 0)
    }

    // The engine stores filter parameters as f32 and widens them back to f64 when
    // the collection is read. A float-aware comparison keeps a successful Apply
    // from being reported as "not saved"; strings/bools compare exactly.
    function filterValuesEqual(a, b) {
        if (typeof a === "number" && typeof b === "number")
            return Math.abs(a - b) <= 1e-6 * Math.max(1, Math.abs(a), Math.abs(b))
        if (Array.isArray(a) && Array.isArray(b)) {
            if (a.length !== b.length)
                return false
            for (let i = 0; i < a.length; ++i) {
                if (!root.filterValuesEqual(a[i], b[i]))
                    return false
            }
            return true
        }
        if (a && b && typeof a === "object" && typeof b === "object") {
            const keysA = Object.keys(a)
            const keysB = Object.keys(b)
            if (keysA.length !== keysB.length)
                return false
            for (let k = 0; k < keysA.length; ++k) {
                if (!(keysA[k] in b)
                        || !root.filterValuesEqual(a[keysA[k]], b[keysA[k]]))
                    return false
            }
            return true
        }
        return a === b
    }

    function filterParam(chain, kind, paramId) {
        for (let i = 0; i < chain.length; ++i) {
            if (chain[i].kind === kind && chain[i][paramId] !== undefined)
                return Number(chain[i][paramId])
        }
        return NaN
    }

    // ------------------------------------------------------------ multiview
    // Geometry invariants checked on the bridge's projection of
    // `ferrous.multiview.geometry/1`: no overlap, every rect inside the canvas,
    // equal tile sizes, dest/label inside their tile.
    function multiviewGeometryReport() {
        const tiles = multiviewBridge.tiles
        const w = multiviewBridge.canvasWidth
        const h = multiviewBridge.canvasHeight
        let overlap = 0
        let outside = 0
        let destOutside = 0
        let labelOutside = 0
        let sizeMismatch = 0
        const firstW = tiles.length > 0 ? tiles[0].width : 0
        const firstH = tiles.length > 0 ? tiles[0].height : 0
        for (let i = 0; i < tiles.length; ++i) {
            const a = tiles[i]
            if (a.x < 0 || a.y < 0 || a.x + a.width > w || a.y + a.height > h)
                outside += 1
            if (a.width !== firstW || a.height !== firstH)
                sizeMismatch += 1
            if (a.destX < a.x || a.destY < a.y
                    || a.destX + a.destWidth > a.x + a.width
                    || a.destY + a.destHeight > a.y + a.height)
                destOutside += 1
            if (a.hasLabel && (a.labelX < a.x || a.labelY < a.y
                    || a.labelX + a.labelWidth > a.x + a.width
                    || a.labelY + a.labelHeight > a.y + a.height))
                labelOutside += 1
            for (let j = i + 1; j < tiles.length; ++j) {
                const b = tiles[j]
                const separated = a.x + a.width <= b.x || b.x + b.width <= a.x
                                  || a.y + a.height <= b.y || b.y + b.height <= a.y
                if (!separated)
                    overlap += 1
            }
        }
        const grid = multiviewBridge.grid
        return {
            "tiles": tiles.length,
            "canvas": w + "x" + h,
            "overlap": overlap,
            "outside": outside,
            "sameSize": sizeMismatch === 0,
            "destInside": destOutside === 0,
            "labelInside": labelOutside === 0,
            "grid": (grid && grid.columns !== undefined)
                    ? grid.columns + "x" + grid.rows : "unavailable"
        }
    }

    // --------------------------------------------------------------- soundboard
    // Local stub wiring until the audio backend exists. The panel stays the
    // owner of its model; these helpers only marshal the ListModel roles to
    // soundboardStore, which writes a temp JSON document atomically.
    function soundboardPadList() {
        const list = []
        const model = soundboardPanel.pads
        for (let i = 0; i < model.count; ++i) {
            const pad = model.get(i)
            list.push({
                          "padId": pad.padId,
                          "label": pad.label,
                          "soundName": pad.soundName,
                          "soundSlot": pad.soundSlot,
                          "hotkey": pad.hotkey,
                          "color": pad.color,
                          "holdMode": pad.holdMode,
                          "retrigger": pad.retrigger,
                          "volume": pad.volume,
                          "playing": pad.playing
                      })
        }
        return list
    }

    function persistSoundboardPads() {
        soundboardStore.persist(root.soundboardPadList())
    }

    function loadSoundboardPads() {
        const pads = soundboardStore.load()
        if (pads && pads.length > 0)
            soundboardPanel.setPads(pads)
    }

    background: Item {
        Rectangle {
            anchors.fill: parent
            color: Theme.bg
        }

        // Static Studio Glass backdrop (bg + three radial blobs). Hidden on the
        // flat shells, where the Rectangle above is the exact palette bg.
        GlassBackdrop {
            anchors.fill: parent
        }
    }

    // Engine event toast: the bounded log lives in EngineBridge; this is the visible "last
    // event" acknowledgement. The event key stays in the log and the status bar - the toast
    // shows the message as a sentence (owner toast pass, chip row). Errors persist until
    // dismissed (a `warn` toast does not time out); successes auto-dismiss after 4 s.
    Connections {
        target: engineBridge
        function onEventLogged(kind, message, error) {
            // A terminal output stop gets the richer completion toast below (final size, drift,
            // or the error and "not retried" for a full disk); the engine's generic success line
            // and stop-finalise error would stack a second, less useful toast. Without the output
            // ABI there is no completion toast, so the generic line stays.
            if (controlsBridge.available
                && !error
                && (message.indexOf("Recording saved") === 0
                    || message === "Stream ended"))
                return
            if (controlsBridge.available && error
                && message.indexOf("Recording failed") === 0)
                return
            const sentence = message !== "" ? message : kind
            // Errors are translated to a sentence with a next step; successes
            // are shown as the engine wrote them.
            toasts.show(error ? ErrorText.human(sentence) : sentence, error ? "warn" : "ok")
        }
    }

    // One toast per completed stop, with what the file/connection finally did: final size and A/V
    // drift, or the error (a disk/permission failure is labelled "not retried"). `stop_seq` on the
    // slot guarantees this fires once even though the status is polled at 4 Hz.
    Connections {
        target: controlsBridge
        function onOutputStopped(id, summary, ok) {
            if (summary !== "")
                toasts.show(summary, ok ? "ok" : "warn")
        }
    }

    // A Start refused by the cached media check still has to say why, even
    // when the banner was dismissed: the same actionable text goes to the
    // toast stack and the status bar's last-error line.
    Connections {
        target: controlsBridge
        function onStartRefused(operation, message) {
            toasts.show("Start refused: " + message, "warn")
            console.log("[media] start refused:", operation, "|", message)
        }
    }

    // Both GPU texture paths failed; fall back to the native child HWND rather
    // than leaving a permanently black preview rectangle.
    Connections {
        target: sharedPreview
        function onNativeFallbackRequested() {
            console.warn("[shared-preview] switching to native child fallback")
            root.nativeFallback = true
        }
    }

    // Toasts: bottom centre, above the status bar, at most three, newest at the bottom
    // (docs/mockups/ui-chrome.html "Toast"). z keeps them over the docks.
    ToastHost {
        id: toasts
        z: 1000
        anchors.horizontalCenter: parent.horizontalCenter
        anchors.bottom: parent.bottom
        anchors.bottomMargin: statusBar.height + Theme.space5
    }

    // --verify collection evidence: the exact JSON written to
    // <verify-dir>/collection.json, shown over the live workspace so it appears
    // in the same root-window screenshot as the populated panels.
    Rectangle {
        id: collectionEvidence

        visible: root.collectionEvidenceVisible
        z: 1500
        anchors.centerIn: parent
        width: Math.min(980, root.width - 120)
        height: Math.min(680, root.height - 140)
        radius: Theme.radius
        color: Theme.surface
        border.width: 1
        border.color: Theme.accentDim

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: Theme.space4
            spacing: Theme.space3

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.space3

                Text {
                    Layout.fillWidth: true
                    text: "COLLECTION JSON · " + verifyDir + "/collection.json"
                    color: Theme.text
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontTable
                    elide: Text.ElideMiddle
                }

                FerrousButton {
                    text: "Close"
                    compact: true
                    onClicked: root.collectionEvidenceVisible = false
                }
            }

            Rectangle { Layout.fillWidth: true; height: 1; color: Theme.lineSoft }

            ScrollView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true

                TextArea {
                    readOnly: true
                    selectByMouse: true
                    wrapMode: TextEdit.NoWrap
                    color: Theme.muted
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMeta
                    text: {
                        if (!root.collectionEvidenceVisible)
                            return ""
                        try {
                            return JSON.stringify(JSON.parse(engineBridge.collectionJson), null, 2)
                        } catch (error) {
                            return engineBridge.collectionJson
                        }
                    }
                    background: Rectangle {
                        color: Theme.panel
                        radius: Theme.radiusSm
                        border.width: 1
                        border.color: Theme.border
                    }
                }
            }

            Text {
                Layout.fillWidth: true
                text: engineBridge.collectionStatus
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }
    }

    // 1/2/3 switch the three palettes, matching the theme spike.
    Shortcut {
        sequence: "1"
        context: Qt.ApplicationShortcut
        onActivated: Theme.style = Theme.Style.Graphite
    }
    Shortcut {
        sequence: "2"
        context: Qt.ApplicationShortcut
        onActivated: Theme.style = Theme.Style.Glass
    }
    Shortcut {
        sequence: "3"
        context: Qt.ApplicationShortcut
        onActivated: Theme.style = Theme.Style.Broadcast
    }
    // Settings sits next to Setup & Benchmark in the View menu.
    Shortcut {
        sequence: "Ctrl+,"
        context: Qt.ApplicationShortcut
        onActivated: settingsDialog.openDialog()
    }

    // ------------------------------------------------------------ command palette
    // Ctrl+K opens the palette from anywhere (the app bar's entry and View -> Command palette
    // do the same). The palette owns no actions: it is handed live entries and calls back.
    Shortcut {
        sequence: "Ctrl+K"
        context: Qt.ApplicationShortcut
        onActivated: root.openPalette()
    }

    function openPalette() {
        commandPalette.entries = root.paletteEntries()
        commandPalette.openPalette()
    }

    function paletteEntries() {
        const out = []
        const cmd = function (key, label, glyph, shortcut, enabled, reason) {
            out.push({ kind: "command", key: key, label: label, glyph: glyph,
                       shortcut: shortcut || "", detail: "",
                       enabled: enabled !== false, reason: reason || "" })
        }
        const engineUp = controlsBridge.available
        const noEngine = qsTr("engine not ready")
        cmd("settings", qsTr("Open Settings"), "\uE713", "Ctrl+,")
        cmd("appearance", qsTr("Appearance: theme and glass level"), "\uE790", "")
        cmd("theme:graphite", qsTr("Theme: Graphite"), "\uE790", "1")
        cmd("theme:glass", qsTr("Theme: Studio Glass"), "\uE790", "2")
        cmd("theme:broadcast", qsTr("Theme: Broadcast"), "\uE790", "3")
        // Studio mode (the engine's preview/program pair). Checked state is the engine's own
        // `enabled`; unavailable (CPU fallback) keeps it disabled with the reason.
        const studioDisabledReason = studioBridge.reason !== "" ? studioBridge.reason
                                                                : qsTr("studio mode needs the GPU compositor")
        cmd("studio", studioBridge.enabled ? qsTr("Studio mode: off") : qsTr("Studio mode: on"),
            "\uE7B3", "",
            studioBridge.enabled || studioBridge.available,
            studioBridge.enabled || studioBridge.available ? "" : studioDisabledReason)
        cmd("record", controlsBridge.record.state === "running" ? qsTr("Stop recording")
                                                                  : qsTr("Start recording"),
            "\uE7C8", "",
            engineUp && !controlsBridge.record.pending, engineUp ? qsTr("starting") : noEngine)
        cmd("stream", controlsBridge.stream.state === "running" ? qsTr("End stream")
                                                                  : qsTr("Start stream"),
            "\uE702", "",
            engineUp && !controlsBridge.stream.pending, engineUp ? qsTr("starting") : noEngine)
        cmd("setup", qsTr("Setup & Benchmark"), "\uE9D9", "")
        cmd("preflight", qsTr("Pre-flight checks"), "\uE73E", "")
        cmd("obsimport", qsTr("Import from OBS"), "\uE896", "")
        cmd("diagnostics", qsTr("Save diagnostics"), "\uE946", "")
        cmd("report", qsTr("Report a problem"), "\uE946", "")
        cmd("pasteimage", qsTr("Paste image as source"), "\uE8B9", "")
        cmd("overlay", root.diagnosticsMode ? qsTr("Hide diagnostics overlay")
                                            : qsTr("Show diagnostics overlay"),
            "\uE946", "Ctrl+Shift+D")
        cmd("layout:save", qsTr("Save layout"), "\uE74E", "")
        cmd("layout:restore", qsTr("Restore layout"), "\uE777", "")
        cmd("layout:reset", qsTr("Reset layout to default"), "\uE7A7", "")
        const docks = [
            ["browser", qsTr("Browser panel"), root.browserOpen],
            ["soundboard", qsTr("Soundboard panel"), root.soundboardOpen],
            ["tiktok", qsTr("TikTok LIVE panel"), root.tiktokOpen],
            ["tiktokChat", qsTr("TikTok LIVE Chat panel"), root.tiktokChatOpen],
            ["vst3", qsTr("VST3 plugins"), root.vst3Open],
            ["filters", qsTr("Filters"), root.filtersOpen],
            ["multiview", qsTr("Multiview / projectors"), root.multiviewOpen],
            ["vertical", qsTr("Vertical canvas"), root.verticalOpen],
            ["link", qsTr("Ferrous Link"), root.linkOpen]
        ]
        for (let d = 0; d < docks.length; ++d)
            cmd("dock:" + docks[d][0],
                (docks[d][2] ? qsTr("Hide ") : qsTr("Show ")) + docks[d][1], "\uE8A1", "")

        const scenes = engineBridge.scenes
        for (let i = 0; i < scenes.length; ++i) {
            out.push({ kind: "scene", key: "scene:" + i, label: String(scenes[i].name),
                       glyph: "\uE8B9", shortcut: "",
                       detail: i === engineBridge.activeScene ? qsTr("on air") : qsTr("scene"),
                       enabled: true, reason: "", index: i })
        }
        const sources = engineBridge.sources
        for (let j = 0; j < sources.length; ++j) {
            out.push({ kind: "source", key: "source:" + sources[j].id,
                       label: String(sources[j].name), glyph: "\uE91B", shortcut: "",
                       detail: sources[j].kind !== undefined ? String(sources[j].kind)
                                                              : qsTr("source"),
                       enabled: true, reason: "", sourceId: Number(sources[j].id) })
        }
        return out
    }

    function runPaletteEntry(entry) {
        if (entry.kind === "scene") {
            engineBridge.setActiveScene(entry.index)
            root.sceneName = entry.label
            return
        }
        if (entry.kind === "source") {
            root.selectedSourceId = entry.sourceId
            dockLayout.activatePanel("sources")
            return
        }
        const key = entry.key
        if (key.indexOf("dock:") === 0) {
            const name = key.substring(5)
            const signalName = name + "ToggleRequested"
            toolbar[signalName]()
            return
        }
        switch (key) {
        case "settings": settingsDialog.openDialog(); break
        case "appearance": appearanceOpenTimer.start(); break
        case "theme:graphite": Theme.style = Theme.Style.Graphite; break
        case "theme:glass": Theme.style = Theme.Style.Glass; break
        case "theme:broadcast": Theme.style = Theme.Style.Broadcast; break
        case "studio": {
            const wanted = !studioBridge.enabled
            studioBridge.setEnabled(wanted)
            if (wanted && !studioBridge.enabled) {
                toasts.show(studioBridge.reason !== ""
                                ? studioBridge.reason
                                : qsTr("Studio mode is unavailable on this engine"),
                            "warn")
            }
            break
        }
        case "record":
            if (controlsBridge.record.state === "running")
                controlsBridge.stopRecord()
            else
                controlsBridge.startRecord()
            break
        case "stream":
            if (controlsBridge.stream.state === "running")
                controlsBridge.stopStream()
            else
                controlsBridge.startStream("{}")
            break
        case "setup": setupDialog.openDialog(); break
        case "preflight": preflightDialog.openDialog(); break
        case "obsimport": obsImportDialog.openDialog(); break
        case "diagnostics": diagnosticsDialog.openDialog(); break
        case "report": reportDialog.openDialog(); break
        case "pasteimage": root.pasteImageAsSource(); break
        case "overlay": root.toggleDiagnostics(); break
        case "layout:save": dockLayout.save(); break
        case "layout:restore": dockLayout.restore(); break
        case "layout:reset": dockLayout.resetToDefault(); root.fitDefaultColumns(); break
        }
    }

    // The palette closes on the same tick it reports a choice; the popover opens one tick later
    // so the palette's modal scrim is gone and its outside-press handling cannot dismiss it.
    Timer {
        id: appearanceOpenTimer
        interval: 0
        repeat: false
        onTriggered: toolbar.openAppearance()
    }

    // "Paste image as source": the clipboard helper writes the PNG into the
    // app's config directory and SourcesPanel.addLocalFile maps it through the
    // same catalog adapter a drop uses. A missing image is a banner/toast, never
    // a silent no-op. Nothing is read from the clipboard until this runs.
    function pasteImageAsSource() {
        if (!clipboardBridge.hasImage) {
            const missing = qsTr("The clipboard does not contain an image.")
            sourcesPanel.actionError = missing
            toasts.show(missing, "warn")
            return false
        }
        const path = clipboardBridge.saveImagePng("clipboard")
        if (path === "") {
            const saveError = clipboardBridge.lastError !== ""
                    ? clipboardBridge.lastError
                    : qsTr("The clipboard image could not be saved.")
            sourcesPanel.actionError = saveError
            toasts.show(saveError, "warn")
            return false
        }
        if (!sourcesPanel.addLocalFile(path)) {
            toasts.show(sourcesPanel.actionError !== ""
                            ? sourcesPanel.actionError
                            : qsTr("The clipboard image could not be added."), "warn")
            return false
        }
        dockLayout.activatePanel("sources")
        toasts.show(qsTr("Clipboard image added as a source"), "ok")
        return true
    }

    Connections {
        target: trayBridge
        function onQuitRequested() { Qt.quit() }
    }

    Connections {
        target: ShellActions
        function onReportProblemRequested() { reportDialog.openDialog() }
        function onPasteImageRequested() { root.pasteImageAsSource() }
    }

    CommandPalette {
        id: commandPalette
        onChosen: function (entry) { root.runPaletteEntry(entry) }
    }

    // ---------------------------------------------------------- dock keyboard
    // KDDockWidgets 2.5.1's title-bar buttons are Rectangle+MouseArea: no Tab
    // stop, no Keys, no Accessible. Shipping a patched KDDW QML module is the
    // fragile alternative, so the app owns the keyboard route here: act on the
    // dock that currently holds focus (DockWidget.isFocused). Maximise has no
    // QML API in 2.5.1 and stays mouse-only; see docs/A11Y-AUDIT.md §1.5.
    readonly property var dockWidgets: [
        scenesDw, sourcesDw, previewDw, controlsDw, propertiesDw, mixerDw,
        statsDw, performanceDw, linkDw, browserDw, soundboardDw, tiktokDw,
        tiktokChatDw, vst3Dw, filtersDw, multiviewDw, verticalDw
    ]

    // True when the window's active focus item lies inside the dock's rect.
    // KDDW's `isFocused` can lag a pure QML focus change (no title-bar event),
    // so this is the fallback that keeps Ctrl+W usable from a panel.
    function dockContainsFocus(dw) {
        const panel = root.panelForDock(dw)
        const item = root.activeFocusItem
        // mapToItem across windows (a floating dock) is not meaningful.
        if (!item || !panel || !dw.isOpen || dw.isFloating)
            return false
        const point = item.mapToItem(panel, 0, 0)
        return point.x >= 0 && point.y >= 0
                && point.x < panel.width && point.y < panel.height
    }

    function panelForDock(dw) {
        if (!dw)
            return null
        switch (dw.uniqueName) {
        case "scenes": return scenesPanel
        case "sources": return sourcesPanel
        case "preview": return previewPanel
        case "controls": return controlsPanel
        case "properties": return propertiesPanel
        case "mixer": return mixerPanel
        case "stats": return statsPanel
        case "performance": return performancePanel
        case "link": return linkPanel
        case "vst3": return vst3Panel
        case "filters": return filtersPanel
        case "multiview": return multiviewPanel
        case "vertical": return verticalPanel
        case "browser": return browserPanel
        case "soundboard": return soundboardPanel
        case "tiktok": return tiktokPanel
        case "tiktok-chat": return tiktokChatPanel
        default: return null
        }
    }

    function focusedDockWidget() {
        for (let i = 0; i < dockWidgets.length; ++i) {
            const dw = dockWidgets[i]
            if (dw && dw.isOpen && dw.isFocused)
                return dw
        }
        for (let i = 0; i < dockWidgets.length; ++i) {
            const dw = dockWidgets[i]
            if (dockContainsFocus(dw))
                return dw
        }
        // Last panel made current from the View menu / keyboard. KDDW can drop
        // its group focus after a QML popup closes, so keep the command usable.
        for (let i = 0; i < dockWidgets.length; ++i) {
            const dw = dockWidgets[i]
            if (dw && dw.isOpen && dw.uniqueName === dockLayout.lastActivated)
                return dw
        }
        return null
    }

    function focusedDockId() {
        const dw = focusedDockWidget()
        return dw ? dw.uniqueName : ""
    }

    // Closes the focused dock, then parks focus on the always-visible View
    // button so a keyboard user never ends up with activeFocusItem === null
    // (audit §2.5).
    function closeFocusedDock() {
        const dw = focusedDockWidget()
        if (!dw)
            return ""
        const id = dw.uniqueName
        dw.close()
        toolbar.focusViewButton()
        return id
    }

    function floatFocusedDock() {
        const dw = focusedDockWidget()
        if (!dw)
            return ""
        const id = dw.uniqueName
        dw.isFloating = true
        return id
    }

    // The DockRail's ⋯ menu and empty-state actions land here: the panel names
    // its dock id and asks for a command; Main owns the KDDW objects.
    function dockWidgetById(id) {
        for (let i = 0; i < dockWidgets.length; ++i) {
            if (dockWidgets[i] && dockWidgets[i].uniqueName === id)
                return dockWidgets[i]
        }
        return null
    }

    function runDockCommand(id, command) {
        if (command === "diagnostics") {
            diagnosticsDialog.openDialog()
            return true
        }
        const dw = dockWidgetById(id)
        if (!dw)
            return false
        if (command === "close") {
            dw.close()
            if (dw.isOpen === false)
                toolbar.focusViewButton()
            return true
        }
        if (command === "float") {
            dw.isFloating = true
            return true
        }
        return false
    }

    function toggleDiagnostics() {
        root.diagnosticsMode = !root.diagnosticsMode
    }

    Shortcut {
        sequence: "Ctrl+Shift+D"
        context: Qt.ApplicationShortcut
        onActivated: root.toggleDiagnostics()
    }

    Shortcut {
        sequence: "Ctrl+W"
        context: Qt.ApplicationShortcut
        onActivated: {
            const id = root.closeFocusedDock()
            if (id !== "")
                console.log("[dock] keyboard close:", id)
        }
    }
    Shortcut {
        sequence: "Ctrl+Shift+W"
        context: Qt.ApplicationShortcut
        onActivated: {
            const id = root.floatFocusedDock()
            if (id !== "")
                console.log("[dock] keyboard float:", id)
        }
    }

    // Real compositor readout for the toolbar chip. The shell is event-driven,
    // so the value falls back to "UI idle" when nothing is repainting.
    Connections {
        target: root
        function onFrameSwapped() { root.framesThisSecond += 1 }
    }

    // The compositor-fps readout (preview HUD, toolbar) is only read while an engine is up and the
    // window is the one in front; with no engine or in the background nothing shows it, so the
    // 1 Hz wakeup is not paid for the whole session (docs/A11Y-GAPS.md §5). verify and bench runs
    // always sample.
    Timer {
        interval: 1000
        repeat: true
        running: verifyMode || benchMode || (engineBridge.ready && root.active)
        onRunningChanged: {
            if (!running) {
                root.measuredFps = 0
                root.framesThisSecond = 0
            }
        }
        onTriggered: {
            root.measuredFps = root.framesThisSecond;
            root.framesThisSecond = 0;
            if (verifyMode || benchMode)
                console.log("[qml] compositor fps", root.measuredFps)
            // --bench needs moving engine content, otherwise a static scene is
            // memoised and the shared ring does not publish new slots.
            if (benchMode && engineBridge.ready && !root.verifyColorAdded) {
                if (engineBridge.addSource("test_pattern", "Bench Bars")) {
                    root.verifyColorAdded = true
                    console.log("[bench] added Test Pattern via FFI:",
                                engineBridge.collectionStatus)
                }
            }
        }
    }

    // No-capture cadence run: log for 8 s, then exit. `--bench` (see main.cpp).
    Timer {
        interval: 8000
        repeat: false
        running: benchMode
        onTriggered: Qt.quit()
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Toolbar {
            id: toolbar
            Layout.fillWidth: true
            sceneName: root.sceneName
            measuredFps: root.measuredFps
            nativeFallback: root.nativeFallback
            diagnosticsMode: root.diagnosticsMode
            browserOpen: root.browserOpen
            soundboardOpen: root.soundboardOpen
            tiktokOpen: root.tiktokOpen
            tiktokChatOpen: root.tiktokChatOpen
            vst3Open: root.vst3Open
            filtersOpen: root.filtersOpen
            multiviewOpen: root.multiviewOpen
            verticalOpen: root.verticalOpen
            linkOpen: root.linkOpen
            onNativeFallbackToggled: function (value) {
                root.nativeFallback = value
            }
            onDiagnosticsModeToggled: function (value) {
                root.diagnosticsMode = value
            }
            onMenuOpenChanged: function (open) {
                root.viewMenuOpen = open
            }
            onBrowserToggleRequested: {
                if (browserDw.isOpen)
                    browserDw.close()
                else
                    browserDw.open()
            }
            onSoundboardToggleRequested: {
                if (soundboardDw.isOpen)
                    soundboardDw.close()
                else
                    soundboardDw.open()
            }
            onTiktokToggleRequested: {
                if (tiktokDw.isOpen)
                    tiktokDw.close()
                else
                    tiktokDw.open()
            }
            onTiktokChatToggleRequested: {
                if (tiktokChatDw.isOpen)
                    tiktokChatDw.close()
                else
                    tiktokChatDw.open()
            }
            onVst3ToggleRequested: {
                if (vst3Dw.isOpen)
                    vst3Dw.close()
                else {
                    vst3Dw.open()
                    dockLayout.activatePanel("vst3")
                }
            }
            onFiltersToggleRequested: {
                if (filtersDw.isOpen)
                    filtersDw.close()
                else {
                    filtersDw.open()
                    dockLayout.activatePanel("filters")
                }
            }
            onMultiviewToggleRequested: {
                if (multiviewDw.isOpen)
                    multiviewDw.close()
                else {
                    multiviewDw.open()
                    dockLayout.activatePanel("multiview")
                }
            }
            onVerticalToggleRequested: {
                if (verticalDw.isOpen)
                    verticalDw.close()
                else {
                    verticalDw.open()
                    dockLayout.activatePanel("vertical")
                    verticalBridge.reload()
                }
            }
            onLinkToggleRequested: {
                if (linkDw.isOpen)
                    linkDw.close()
                else {
                    linkDw.open()
                    dockLayout.activatePanel("link")
                    statsBridge.refreshLinkSettings()
                }
            }
            onSaveLayoutRequested: dockLayout.save()
            onRestoreLayoutRequested: dockLayout.restore()
            onResetLayoutRequested: {
            dockLayout.resetToDefault()
            root.fitDefaultColumns()
        }
            onSetupRequested: setupDialog.openDialog()
            onSettingsRequested: settingsDialog.openDialog()
            onObsImportRequested: obsImportDialog.openDialog()
            onPreflightRequested: preflightDialog.openDialog()
            onDiagnosticsRequested: diagnosticsDialog.openDialog()
            onAboutRequested: aboutDialog.openDialog()
            onCloseDockRequested: root.closeFocusedDock()
            onFloatDockRequested: root.floatFocusedDock()
            onPaletteRequested: root.openPalette()
        }

        // Non-blocking gate strip. One strip, two rows, same geometry and
        // styling:
        //   * FFmpeg/encoders: a completed Pre-flight check found a blocking
        //     problem (a missing binary, a Settings path that does not exist,
        //     or no libx264/AAC). A WARN does not show it. Dismiss hides it for
        //     that check result; the next completed check gets a new id and it
        //     comes back if the problem is still there.
        //   * GPU reset (M2 stage 5): "GPU reset — recovering" while the engine
        //     rebuilds its compositor after a device loss. It keeps the last
        //     frame on screen, never blocks Start (an output may still run
        //     through the engine's repeat path) and no modal is involved. It
        //     hides by itself when recovery has published the new epoch and the
        //     preview has re-opened the new shared-ring generation.
        Rectangle {
            id: mediaBanner
            objectName: "mediaBanner"
            // The two rows and the strip's own height all read these, never the
            // child rows' `visible` (a parent `visible` bound to a child's
            // `visible` is not re-evaluated reliably and left the strip at zero
            // height).
            readonly property bool mediaShown: controlsBridge.mediaBannerVisible
            readonly property bool gpuShown: sharedPreview.gpuBannerVisible
            readonly property bool bothShown: mediaShown && gpuShown
            Layout.fillWidth: true
            Layout.preferredHeight: visible
                                    ? (mediaShown ? 42 : 0) + (gpuShown ? 42 : 0)
                                      + (bothShown ? 1 : 0)
                                    : 0
            visible: mediaShown || gpuShown
            color: Theme.panelFill

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.top: parent.top
                height: 1
                color: Theme.lineSoft
            }

            Rectangle {
                anchors.left: parent.left
                anchors.right: parent.right
                anchors.bottom: parent.bottom
                height: 1
                color: Theme.lineSoft
            }

            ColumnLayout {
                anchors.fill: parent
                spacing: 0

                RowLayout {
                    id: mediaRow
                    Layout.fillWidth: true
                    Layout.preferredHeight: 42
                    Layout.leftMargin: 14
                    Layout.rightMargin: 10
                    spacing: Theme.space3
                    visible: mediaBanner.mediaShown

                    Rectangle {
                        width: 7
                        height: 7
                        radius: 3.5
                        color: Theme.warn
                    }

                    Text {
                        text: "FFMPEG"
                        color: Theme.warn
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 1
                    }

                    Text {
                        id: mediaBannerText
                        Layout.fillWidth: true
                        text: controlsBridge.mediaProblem
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        elide: Text.ElideRight

                        HoverHandler { id: mediaBannerHover }
                        FerrousToolTip {
                            text: controlsBridge.mediaProblem
                                          + (controlsBridge.mediaDetail !== ""
                                             && controlsBridge.mediaDetail
                                                !== controlsBridge.mediaProblem
                                             ? "\n" + controlsBridge.mediaDetail : "")
                            shown: mediaBannerHover.hovered
                                             && controlsBridge.mediaProblem !== ""
                        }
                    }

                    FerrousButton {
                        text: "Pre-flight"
                        compact: true
                        onClicked: preflightDialog.openDialog()
                    }

                    FerrousButton {
                        text: "Fix"
                        compact: true
                        accent: true
                        onClicked: preflightBridge.applyMediaFix()
                    }

                    FerrousButton {
                        text: "Dismiss"
                        compact: true
                        onClicked: controlsBridge.dismissMediaBanner()
                    }
                }

                Rectangle {
                    Layout.fillWidth: true
                    Layout.preferredHeight: 1
                    color: Theme.lineSoft
                    visible: mediaBanner.bothShown
                }

                // Device-loss recovery row. No buttons: the engine owns the
                // rebuild and any output restart, and the preview re-opens the
                // ring by itself.
                RowLayout {
                    id: gpuRow
                    objectName: "gpuBanner"
                    Layout.fillWidth: true
                    Layout.preferredHeight: 42
                    Layout.leftMargin: 14
                    Layout.rightMargin: 10
                    spacing: Theme.space3
                    visible: mediaBanner.gpuShown

                    Rectangle {
                        width: 7
                        height: 7
                        radius: 3.5
                        color: Theme.warn
                    }

                    Text {
                        text: "GPU"
                        color: Theme.warn
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                        font.letterSpacing: 1
                    }

                    Text {
                        id: gpuBannerText
                        Layout.fillWidth: true
                        text: sharedPreview.gpuBannerText
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        elide: Text.ElideRight

                        HoverHandler { id: gpuBannerHover }
                        FerrousToolTip {
                            text: sharedPreview.gpuBannerDetail
                            shown: gpuBannerHover.hovered
                                             && sharedPreview.gpuBannerDetail !== ""
                        }
                    }

                    Text {
                        Layout.maximumWidth: 360
                        text: sharedPreview.gpuBannerDetail
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        elide: Text.ElideRight
                    }
                }
            }
        }

        // P3: first-run guidance. Visible only while the workspace is not set
        // up; every step drives the same entry points the panels use.
        SessionSetupStrip {
            id: setupStrip
            Layout.fillWidth: true
            engineReady: engineBridge.ready
            hasSources: engineBridge.sources.length > 0
            hasScenes: engineBridge.scenes.length > 0
            onAddSourceRequested: {
                dockLayout.activatePanel("sources")
                sourcesPanel.openAddMenu()
            }
            onChooseSceneRequested: {
                dockLayout.activatePanel("scenes")
                if (engineBridge.scenes.length === 0)
                    scenesPanel.addSceneNow()
            }
            onStreamRequested: controlsBridge.startStream("{}")
        }

        // KDDockWidgets owns this area: tabs, floating native windows, nested
        // splits and re-docking. The toolbar and status bar stay regular QML.
        KDDW.DockingArea {
            id: dockArea
            Layout.fillWidth: true
            Layout.fillHeight: true
            uniqueName: "FerrousMain"

            KDDW.DockWidget {
                id: scenesDw
                uniqueName: "scenes"
                title: "Scenes"
                objectName: "dw-scenes"

                ScenesPanel {
                    id: scenesPanel
                    dockActive: scenesDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("scenes", command)
                    }
                    onPaletteRequested: root.openPalette()
                    onSceneActivated: function (name) { root.sceneName = name }
                }
            }

            KDDW.DockWidget {
                id: sourcesDw
                uniqueName: "sources"
                title: "Sources"
                objectName: "dw-sources"

                SourcesPanel {
                    id: sourcesPanel
                    dockActive: sourcesDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("sources", command)
                    }
                    selectedSourceId: root.selectedSourceId
                    onSourceSelected: function (sourceId) { root.selectedSourceId = sourceId }
                    onSourcePropertiesRequested: function (sourceId) {
                        root.openSourceProperties(sourceId)
                    }
                    onSourceFiltersRequested: function (sourceId) {
                        root.openSourceFilters(sourceId)
                    }
                    onCreateSourceRequested: function (kind) {
                        root.openSourceProperties(root.selectedSourceId, kind)
                    }
                }
            }

            KDDW.DockWidget {
                id: previewDw
                uniqueName: "preview"
                title: "Preview"
                objectName: "dw-preview"

                PreviewPanel {
                    id: previewPanel
                    dockActive: previewDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("preview", command)
                    }
                    onSnapshotFinished: function (ok, path) {
                        toasts.show(ok ? qsTr("Snapshot saved: %1").arg(path)
                                       : qsTr("Snapshot failed: %1").arg(path),
                                   ok ? "ok" : "warn")
                    }
                    onStudioUnavailable: function (reason) {
                        toasts.show(reason, "warn")
                    }
                    sceneName: root.sceneName
                    measuredFps: root.measuredFps
                    nativeFallback: root.nativeFallback
                    verticalDockOpen: verticalPanel.visible
                    studioMode: studioBridge.enabled
                    // Program-canvas direct editing (docs/wip/ui-parity/CANVAS-EDITING.md):
                    // the Sources tree owns the selection and this pane follows it both ways.
                    selectedSourceId: root.selectedSourceId
                    sceneSources: engineBridge.sources
                    // No overlay while a dialog or an in-scene popup covers the program.
                    modalOpen: setupDialog.visible || settingsDialog.visible
                               || obsImportDialog.visible || preflightDialog.visible
                               || diagnosticsDialog.visible || reportDialog.visible
                               || aboutDialog.visible
                               || firstRunDialog.visible || sourcePropertiesDialog.visible
                               || filtersDialog.visible || commandPalette.opened
                               || root.viewMenuOpen || toolbar.appearanceOpen
                    onSourceSelected: function (sourceId) {
                        root.selectedSourceId = sourceId
                    }
                }
            }

            KDDW.DockWidget {
                id: controlsDw
                uniqueName: "controls"
                // Vocabulary pass: the tab, the View menu group and the palette
                // all say Session. uniqueName stays "controls" so saved layouts
                // and every verify case keep working.
                title: "Session"
                objectName: "dw-controls"

                ControlsPanel {
                    id: controlsPanel
                    dockActive: controlsDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("controls", command)
                    }
                }
            }

            KDDW.DockWidget {
                id: propertiesDw
                uniqueName: "properties"
                title: "Properties"
                objectName: "dw-properties"

                PropertiesPanel {
                    id: propertiesPanel
                    dockActive: propertiesDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("properties", command)
                    }
                    selectedSourceId: root.selectedSourceId
                    onAddSourceRequested: {
                        if (!sourcesDw.isOpen)
                            sourcesDw.open()
                        dockLayout.activatePanel("sources")
                        sourcesPanel.openAddMenu()
                    }
                    onSourceCreated: {
                        if (engineBridge.sources.length > 0)
                            sourcesPanel.selectId(engineBridge.sources[engineBridge.sources.length - 1].id)
                    }
                    onFiltersRequested: {
                        root.openSourceFilters(root.selectedSourceId)
                    }
                }
            }

            KDDW.DockWidget {
                id: mixerDw
                uniqueName: "mixer"
                title: "Mixer"
                objectName: "dw-mixer"

                MixerPanel {
                    id: mixerPanel
                    dockActive: mixerDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("mixer", command)
                    }
                }
            }

            KDDW.DockWidget {
                id: statsDw
                uniqueName: "stats"
                title: "Stats"
                objectName: "dw-stats"

                StatsPanel {
                    id: statsPanel
                    hostWindow: root
                    dockActive: statsDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("stats", command)
                    }
                }
            }

            KDDW.DockWidget {
                id: performanceDw
                uniqueName: "performance"
                title: "Performance"
                objectName: "dw-performance"

                PerformancePanel {
                    id: performancePanel
                    hostWindow: root
                    dockActive: performanceDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("performance", command)
                    }
                }
            }

            KDDW.DockWidget {
                id: linkDw
                uniqueName: "link"
                title: "Ferrous Link"
                objectName: "dw-link"

                LinkPanel {
                    id: linkPanel
                    hostWindow: root
                    dockActive: linkDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("link", command)
                    }
                    onOpenSettingsRequested: {
                        settingsDialog.openDialog()
                        settingsDialog.selectTab("link")
                    }
                }
            }

            KDDW.DockWidget {
                id: browserDw
                uniqueName: "browser"
                title: "Browser"
                objectName: "dw-browser"

                BrowserPanel {
                    id: browserPanel
                }
            }

            KDDW.DockWidget {
                id: soundboardDw
                uniqueName: "soundboard"
                title: "Soundboard"
                objectName: "dw-soundboard"

                SoundboardPanel {
                    id: soundboardPanel
                    columns: 4
                    rows: 4
                    seedDemoPads: false

                    // Stub wiring: status bar/log until the Rust audio backend
                    // lands; persistence is local JSON only.
                    onPadTriggered: function (pad) { soundboardStore.noteTriggered(pad) }
                    onPadReleased: function (padId) { soundboardStore.noteReleased(padId) }
                    onStopAllRequested: soundboardStore.noteStopAll()
                    onPadAdded: function (pad) { root.persistSoundboardPads() }
                    onPadRemoved: function (padId) { root.persistSoundboardPads() }
                    onPadPatched: function (patch) { root.persistSoundboardPads() }
                    onBrowseRequested: function (padId) { soundboardStore.noteBrowse(padId) }
                }
            }

            KDDW.DockWidget {
                id: tiktokDw
                uniqueName: "tiktok"
                title: "TikTok LIVE"
                objectName: "dw-tiktok"

                TikTokDock {
                    id: tiktokPanel
                }
            }

            KDDW.DockWidget {
                id: tiktokChatDw
                uniqueName: "tiktok-chat"
                title: "TikTok LIVE Chat"
                objectName: "dw-tiktok-chat"

                TikTokChatDock {
                    id: tiktokChatPanel
                }
            }

            KDDW.DockWidget {
                id: vst3Dw
                uniqueName: "vst3"
                title: "VST3"
                objectName: "dw-vst3"

                Vst3Panel {
                    id: vst3Panel
                    dockFloating: vst3Dw.isFloating
                }
            }

            KDDW.DockWidget {
                id: filtersDw
                uniqueName: "filters"
                title: "Filters"
                objectName: "dw-filters"

                FiltersPanel {
                    id: filtersPanel
                    dockActive: filtersDw.isFocused
                    onDockCommand: function (command) {
                        root.runDockCommand("filters", command)
                    }
                    selectedSourceId: root.selectedSourceId
                }
            }

            KDDW.DockWidget {
                id: multiviewDw
                uniqueName: "multiview"
                title: "Multiview"
                objectName: "dw-multiview"

                MultiviewPanel {
                    id: multiviewPanel
                    // The projector controller lives at the shell root: a projector window is an
                    // output and must outlive this dock.
                    projectorController: projectorOutput
                }
            }

            KDDW.DockWidget {
                id: verticalDw
                uniqueName: "vertical"
                title: "Vertical"
                objectName: "dw-vertical"

                VerticalPanel {
                    id: verticalPanel
                    dockFloating: verticalDw.isFloating

                    // Plan the first time the dock becomes visible (the engine
                    // starts async). A plan already loaded is kept: reopening
                    // the dock must not discard local edits; scene switches are
                    // followed by the bridge itself.
                    onVisibleChanged: {
                        if (visible && verticalBridge.sceneIndex < 0)
                            verticalBridge.reload()
                    }
                }
            }
        }

        StatusBar {
            id: statusBar
            Layout.fillWidth: true
            nativeFallback: root.nativeFallback
            diagnostics: root.diagnosticsMode
            onDiagnosticsRequested: root.toggleDiagnostics()
            // The health row's activation: Stats carries the figures behind the
            // glance. activatePanel() opens a closed dock and raises a tabbed one;
            // a layout without Stats falls back to the Mixer, where the loudness
            // verdict is computed.
            onStatsRequested: {
                if (!dockLayout.activatePanel("stats"))
                    dockLayout.activatePanel("mixer")
            }
        }
    }

    // Persist the workspace while it is still alive. Neither onClosing nor aboutToQuit works: KDDW has
    // closed every dock by then, so both see zero open panels (that is how the blank-window envelope was
    // written). This saves only when the report actually changes, so an idle app writes nothing, and it
    // does not start until the startup sequence has settled on a layout.
    property string layoutSignature: ""
    property bool layoutReady: false

    // A signature of the *layout*, not of the report: tab selection and focus move the report's
    // tabIndex/currentIndex on their own, which made the autosave write every couple of seconds for
    // no reason. Only open/floating/tabbed membership, group composition and floating geometry count.
    function layoutStructureKey() {
        var key = ""
        try {
            const report = JSON.parse(dockLayout.panelReport())
            const groups = []
            for (var g = 0; g < report.groups.length; ++g) {
                const docks = report.groups[g].docks.slice()
                docks.sort()
                groups.push(docks.join("+"))
            }
            groups.sort()
            key = "w" + report.floatingWindows + "|g" + groups.join(";")
            for (var i = 0; i < report.panels.length; ++i) {
                const panel = report.panels[i]
                key += "|" + panel.name
                        + (panel.open ? "o" : "-")
                        + (panel.floating ? "f" : "-")
                        + (panel.tabbed ? "t" : "-")
                if (panel.floatingRect) {
                    key += Math.round(panel.floatingRect.x) + ","
                            + Math.round(panel.floatingRect.y) + ","
                            + Math.round(panel.floatingRect.width) + "x"
                            + Math.round(panel.floatingRect.height)
                }
            }
        } catch (e) {
            return ""
        }
        return key
    }

    Timer {
        id: layoutAutosave
        interval: 3000
        repeat: true
        running: root.layoutReady && root.visible && !verifyMode && !verifyRestoreMode
                 && !verifyBadMode && !benchMode
        onTriggered: {
            const key = root.layoutStructureKey()
            if (key === "" || key === root.layoutSignature)
                return
            root.layoutSignature = key
            dockLayout.save()
        }
    }

    // --studio-mode evidence flag: the engine is not available yet at QML
    // completion, so this retries on the bridge's first ready state.
    property bool startupStudioApplied: false
    function maybeStartStudio() {
        if (typeof startupStudioMode === "undefined" || !startupStudioMode
                || root.startupStudioApplied || !studioBridge.available)
            return
        root.startupStudioApplied = true
        studioBridge.setEnabled(true)
    }
    Connections {
        target: studioBridge
        function onStateChanged() { root.maybeStartStudio() }
    }

    Component.onCompleted: {
        root.maybeStartStudio()
        buildDefaultLayout()

        // Publish the starting filters A/B demand answer: `onFilterAbOnScreenChanged` only runs on
        // a change, and the bridge defaults to "not on screen", so an already-open Filters dock
        // would otherwise never tell it the truth (FILTERS-AB §10.7, Main.qml is the only writer).
        filtersBridge.setPreviewPaneVisible(root.filterAbOnScreen)

        // Attach the optional native fallback once the QML tree (and
        // previewArea) exists. It starts disabled: the shared texture is the
        // default path.
        previewBridge.enabled = root.nativeFallback
        previewBridge.attach(root, previewPanel.previewItem)
        sharedPreview.enabled = !root.nativeFallback
        // Browser dock: attach the placeholder; WebView2 starts lazily the
        // first time the dock becomes visible (View → Browser).
        browserBridge.attach(root, browserPanel.browserItem)
        // VST3 editor host: the placeholder is only a rectangle; the native
        // child HWND follows it once a plugin editor is opened.
        vst3Bridge.attachEditor(root, vst3Panel.editorItem)

        // Soundboard stub: restore the persisted pad model in normal and
        // restore runs. --verify starts empty so its fixture is deterministic.
        if (!verifyMode)
            root.loadSoundboardPads()

        if (verifyMode || verifyRestoreMode)
            root.requestActivate()

        // Seed the meter rate before the first activeChanged (the window may
        // already be active when QML completes).
        mixerBridge.setWindowActive(root.active)
        // Seed the Stats/Performance gate from the default layout (the panels
        // become visible on the first layout pass; visibleChanged covers later).
        root.updateStatsVisibility()

        startupLayoutTimer.start()
    }

    // Evidence only: close the panel after it has been live for a while, so the state a user reaches
    Timer {
        id: screenshotTimer
        interval: typeof screenshotDelayMs !== "undefined" ? screenshotDelayMs : 4000
        repeat: false
        onTriggered: {
            if (typeof screenshotPath !== "undefined" && screenshotPath !== "") {
                if (typeof floatPanelName !== "undefined" && floatPanelName !== "")
                    dockLayout.captureFloating(screenshotPath)
                else
                    dockLayout.captureRoot(screenshotPath)
            }
        }
    }
    // by closing the preview mid-stream (a lease in flight) can be measured.
    Timer {
        id: hidePanelTimer
        interval: hidePanelDelayMs
        repeat: false
        onTriggered: dockLayout.closePanel(hidePanelName)
    }
    // First layout pass: fix the nested-split column widths, capture the canonical default, then load the
    // saved envelope when there is one. `buildDefaultLayout()` above is a registry operation: it leaves
    // the docks reported open but nothing is materialised in the dock area until a layout pass applies
    // one. On a first run (no saved envelope) nothing applied the captured default, so the window showed
    // an empty dock area while every panel read `open: true`.
    Timer {
        id: startupLayoutTimer
        interval: 60
        repeat: false
        onTriggered: {
            root.fitDefaultColumns()
            dockLayout.captureDefault()
            // --verify and --bench keep the registry-only default: their dock cases materialise panels
            // themselves, and applying a saved/applied layout first wedges the first tabPanel(). Only a
            // normal launch needs the default materialised, or the window opens with an empty dock area.
            if (!verifyMode && !benchMode && !verifyBadMode) {
                if (!dockLayout.restoreOnStartup()) {
                    // A fresh profile (or a refused envelope) keeps the
                    // declarative layout from buildDefaultLayout(): it is the
                    // approved composition and fitDefaultColumns() has just
                    // corrected it. Re-applying the captured default through
                    // LayoutSaver is not free — the relative-size round trip
                    // hands a collapsed 80 px Scenes column and a taller band
                    // back — so the default is applied only when the user asks
                    // for Reset, where the same fit runs again afterwards.
                    root.fitDefaultColumns()
                    // KDDW can re-distribute the nested splits after the first
                    // pass (measured: Scenes 176 at 60 ms, 80 by the time the
                    // window is painted), so fit once more when it settles.
                    settleFitTimer.start()
                }
                console.log("[layout] startup sizes:",
                            "scenes", dockLayout.panelWidth("scenes"),
                            "sources", dockLayout.panelWidth("sources"),
                            "stats", dockLayout.panelWidth("stats"),
                            "band", dockLayout.panelHeight("mixer"))
            } else if (verifyMode) {
                // The verify composition case asserts the same sizes, so the
                // declarative default gets the same settle correction.
                settleFitTimer.start()
            }
            root.layoutReady = true
            if (typeof openDialogName !== "undefined" && openDialogName !== "") {
                const openList = engineBridge.sources
                const openId = openList.length > 0 ? Number(openList[0].id) : -1
                if (openDialogName === "about")
                    aboutDialog.open()
                else if (openId > 0) {
                    if (openDialogName === "properties")
                        root.openSourceProperties(openId)
                    else if (openDialogName === "filters")
                        root.openSourceFilters(openId)
                }
            }
            if (typeof floatPanelName !== "undefined" && floatPanelName !== "") {
                if (!dockLayout.floatPanel(floatPanelName, floatPanelW, floatPanelH))
                    console.warn("[float-panel] failed:", dockLayout.lastError)
            }
            if (typeof screenshotPath !== "undefined" && screenshotPath !== "")
                screenshotTimer.start()
            if (showPanelName !== "") {
                for (let i = 0; i < root.dockWidgets.length; ++i) {
                    const dw = root.dockWidgets[i]
                    if (dw.uniqueName === showPanelName) {
                        dw.open()
                        dockLayout.activatePanel(showPanelName)
                        break
                    }
                }
            }
            if (hidePanelName !== "") {
                if (hidePanelDelayMs > 0)
                    hidePanelTimer.start()
                else
                    dockLayout.closePanel(hidePanelName)
            }
            // Migration may rewrite the whole layout (it force-closes every dock first), so it must
            // not start against a half-built or half-restored workspace.
            migrateBridge.startAutoPrompt()
        }
    }

    // Second fit, after the nested splits have settled. Idempotent: a layout
    // that already holds the approved sizes is left alone.
    Timer {
        id: settleFitTimer
        interval: 400
        repeat: false
        onTriggered: {
            root.fitDefaultColumns()
            console.log("[layout] settled sizes:",
                        "scenes", dockLayout.panelWidth("scenes"),
                        "sources", dockLayout.panelWidth("sources"),
                        "stats", dockLayout.panelWidth("stats"),
                        "band", dockLayout.panelHeight("mixer"))
        }
    }

    // Automated evidence run: wait for the engine and the first shared-texture
    // frame, then capture the default QSG path, overlays over the texture, the
    // palettes, resize/SplitView tracking, the native fallback, the default
    // docked layout, a tab group, a floating group, and the saved envelope.
    // Invoked with --verify [--verify-dir <path>], or trimmed with --verify-smoke /
    // --verify-from / --verify-to (see `advanceVerify`).


    // --verify only: counts the shared controls under an item and lists any stock Qt control
    // left. "stock == 0" is the finish line of the component migration; every panel evidence
    // case calls verifyAudit.report/find, so this instance is what makes those cases able to
    // run at all. It was dropped when the component-migration merge resolved Main.qml, which
    // left eight cases throwing ReferenceError and the run wedging on the first of them.
    VerifyAudit {
        id: verifyAudit
    }

    // --verify only: the same picker the editor opens, driven directly so the evidence run can
    // screenshot it without clicking through a dock.
    SourcePicker {
        id: verifySourcePicker
        visible: false
    }
    // The ids the evidence harness drives. Declared here so the ids
    // resolve in Main.qml; the harness receives them as `ctx`.
    VerifyHarness {
        id: verifyHarness
        root: root
        ctx: QtObject {
            readonly property var appearance: appearance
            readonly property var browserDw: browserDw
            readonly property var browserPanel: browserPanel
            readonly property var controlsPanel: controlsPanel
            readonly property var diagnosticsDialog: diagnosticsDialog
            readonly property var filtersDw: filtersDw
            readonly property var filtersPanel: filtersPanel
            readonly property var firstRunDialog: firstRunDialog
            readonly property var linkDw: linkDw
            readonly property var linkPanel: linkPanel
            readonly property var mediaBanner: mediaBanner
            readonly property var mixerPanel: mixerPanel
            readonly property var multiviewDw: multiviewDw
            readonly property var multiviewPanel: multiviewPanel
            readonly property var obsImportDialog: obsImportDialog
            readonly property var performanceDw: performanceDw
            readonly property var performancePanel: performancePanel
            readonly property var preflightDialog: preflightDialog
            readonly property var previewPanel: previewPanel
            readonly property var projectorOutput: projectorOutput
            readonly property var propertiesPanel: propertiesPanel
            readonly property var scenesDw: scenesDw
            readonly property var scenesPanel: scenesPanel
            readonly property var settingsDialog: settingsDialog
            readonly property var setupDialog: setupDialog
            readonly property var soundboardDw: soundboardDw
            readonly property var soundboardPanel: soundboardPanel
            readonly property var sourcesPanel: sourcesPanel
            readonly property var statsDw: statsDw
            readonly property var statsPanel: statsPanel
            readonly property var statusBar: statusBar
            readonly property var tiktokChatDw: tiktokChatDw
            readonly property var tiktokChatPanel: tiktokChatPanel
            readonly property var tiktokDw: tiktokDw
            readonly property var tiktokPanel: tiktokPanel
            readonly property var toasts: toasts
            readonly property var toolbar: toolbar
            readonly property var verifyAudit: verifyAudit
            readonly property var verifySourcePicker: verifySourcePicker
            readonly property var verticalDw: verticalDw
            readonly property var verticalPanel: verticalPanel
            readonly property var vst3Dw: vst3Dw
            readonly property var vst3Panel: vst3Panel
        }
    }


    // --verify-sizes: the gap in the evidence run. Every capture was at 1440x860, so nothing proved the
    // docks still fit when the window shrinks, grows or is clamped by the screen. This walks four sizes,
    // captures the whole window at each, and asserts every open docked panel stays inside it.
    property bool verifySizesMode: Qt.application.arguments.indexOf("--verify-sizes") >= 0
    property int verifySizeStep: 0
    property bool verifySizePending: false
    readonly property var verifySizeList: [[720, 520], [1100, 700], [1440, 860], [1920, 1080]]

    Timer {
        interval: 1100
        repeat: true
        running: root.verifySizesMode && engineBridge.ready && root.verifySizeStep <= root.verifySizeList.length
        onTriggered: {
            const step = root.verifySizeStep
            if (step >= root.verifySizeList.length) {
                // Exit on the failures: a gate that always returns 0 is not a gate.
                console.log("[verify-sizes] summary: failures=" + root.verifyFailures
                            + " sizes=" + root.verifySizeList.length
                            + " RESULT=" + (root.verifyFailures > 0 ? "FAIL" : "PASS"))
                root.verifySizeStep = root.verifySizeList.length + 1
                Qt.exit(root.verifyFailures > 0 ? 1 : 0)
                return
            }
            const want = root.verifySizeList[step]
            // Screen may clamp the request (1920 on a 1440 panel), so apply once and then measure
            // whatever the window actually became instead of waiting for equality forever.
            if (!root.verifySizePending) {
                root.verifySizePending = true
                root.width = want[0]
                root.height = want[1]
                return  // next tick measures after the relayout
            }
            root.verifySizePending = false
            const w = Math.round(root.width)
            const h = Math.round(root.height)
            dockLayout.captureRoot(verifyDir + "/size-" + w + "x" + h + ".png")
            const report = JSON.parse(dockLayout.panelReport())
            let bad = 0
            for (let i = 0; i < report.panels.length; ++i) {
                const panel = report.panels[i]
                if (!panel.open || panel.floating)
                    continue
                const r = panel.rect !== undefined ? panel.rect : null
                if (r === null)
                    continue
                const inside = r.x >= -1 && r.y >= -1
                        && r.x + r.width <= w + 1 && r.y + r.height <= h + 1
                if (!inside) {
                    ++bad
                    console.log("[verify-sizes] out of bounds", w + "x" + h, panel.name,
                                JSON.stringify(r))
                }
            }
            root.verifyFailures += bad
            console.log("[verify-sizes]", w + "x" + h, "panels:", report.panels.length, "bad:", bad)
            root.verifySizeStep = step + 1
        }
    }

    // Setup & Benchmark (Auto-tune this PC). A Popup in the overlay layer, not
    // a dock: it is deliberately absent from the KDDW manifest and the dock
    // schema. View → Setup & Benchmark… opens it.
    SetupDialog {
        id: setupDialog
    }

    // Settings — generated from ferrous.config.schema/1. View → Settings… or
    // Ctrl+, opens it. It is an in-window Popup, not a dock.
    SettingsDialog {
        id: settingsDialog
        onMigrateRequested: {
            settingsDialog.closeDialog()
            firstRunDialog.openDialog(true)
        }
    }

    // Import from OBS, Pre-flight checks and Save diagnostics. All three are
    // overlay Popups: no dock manifest entry, no schema bump, no native child
    // HWND. The three bridges load their DLL at startup.
    ObsImportDialog {
        id: obsImportDialog
    }

    PreflightDialog {
        id: preflightDialog
    }

    DiagnosticsDialog {
        id: diagnosticsDialog
    }

    // Report a problem — the guided version of the same bridge. It owns no
    // archive logic: preview/write/reveal all call diagnosticsBridge, and the
    // GitHub issues page is opened externally in the browser.
    ReportProblemDialog {
        id: reportDialog
        onDiagnosticsRequested: diagnosticsDialog.openDialog()
    }

    // About — version, licence, the engine log and the honest update state.
    // Opened from the app-bar "..." menu; its one action opens the
    // DiagnosticsDialog above, so it needs no bridge of its own.
    AboutDialog {
        id: aboutDialog
        onDiagnosticsRequested: {
            aboutDialog.close()
            diagnosticsDialog.openDialog()
        }
    }

    // First-run migration consent. An in-window Popup; shown once on a first
    // launch when a classic profile exists and the migration is unanswered.
    // View → Settings… → "Migrate from the classic app…" re-runs it.
    FirstRunDialog {
        id: firstRunDialog
    }

    // Properties — the dialog that replaced the Properties dock. The body is the
    // same generated SourceEditor (staged until OK), so nothing the dock could do
    // is lost. `sourceId` is gated on visibility so a closed dialog never polls the
    // engine; create mode uses -1 so a picked device is staged for the new source
    // instead of rewriting the current selection.
    SourcePropertiesDialog {
        id: sourcePropertiesDialog
        title: propsEditor && propsEditor.createMode ? qsTr("Add source") : qsTr("Properties")
        subtitle: root.selectedSourceId > 0
                  ? qsTr("id %1").arg(Number(root.selectedSourceId)) : ""
        sourceName: propertiesPanel.sourceData.valid ? String(propertiesPanel.sourceData.name) : ""
        kindLabel: propertiesPanel.sourceData.valid ? String(propertiesPanel.sourceData.kindLabel) : ""
        footerNote: propsEditor && propsEditor.createMode
                    ? (propsEditor.canCreate()
                       ? qsTr("Create adds the source · Return")
                       : qsTr("Pick the device to create · Cancel discards"))
                    : qsTr("Changes stage until OK · Cancel leaves the source as it was")
        editor: propsEditor
        onClosed: propsEditor.createKind = ""
        onApplyRequested: {
            if (root.selectedSourceId > 0)
                sourcesPanel.selectId(root.selectedSourceId)
        }

        SourceEditor {
            id: propsEditor
            anchors.fill: parent
            sourceId: propsEditor.createMode || !sourcePropertiesDialog.visible
                      ? -1 : root.selectedSourceId
            onCreated: {
                const list = engineBridge.sources
                if (list.length > 0)
                    sourcesPanel.selectId(list[list.length - 1].id)
            }
        }
    }

    // Filters — the dialog that replaced the Filters dock. Rows, kind groups and
    // state come from FiltersBridge verbatim; every edit is an intent back into it.
    FiltersDialog {
        id: filtersDialog
        sourceName: filtersBridge.sourceName
        rows: filtersBridge.rows
        kindGroups: filtersBridge.kindGroups
        maxChain: filtersBridge.maxChain
        dirty: filtersBridge.dirty
        valid: filtersBridge.valid
        statusText: filtersBridge.lastError !== "" ? filtersBridge.lastError
                                                  : filtersBridge.status
        statusWarn: filtersBridge.lastError !== "" || !filtersBridge.valid
        onAddRequested: function (kindId) { filtersBridge.add(kindId) }
        onRemoveRequested: function (index) { filtersBridge.remove(index) }
        onMoveRequested: function (from, to) { filtersBridge.move(from, to) }
        onEnabledRequested: function (index, enabled) {
            filtersBridge.setEnabled(index, enabled)
        }
        onParamEdited: function (index, paramId, value) {
            filtersBridge.setParam(index, paramId, value)
        }
        onResetRequested: function (index) { root.resetFilterParams(index) }
        onAdvancedRequested: function (index, open) {
            filtersBridge.setAdvanced(index, open)
        }
        onApplyRequested: filtersBridge.apply()
        onCloseRequested: filtersBridge.revert()
    }

    Connections {
        target: migrateBridge
        function onPromptWanted() { firstRunDialog.openDialog(false) }
    }

    // ---------------------------------------------------------------- projectors
    // One controller per shell. A projector window is an *output*, so it must outlive the
    // Multiview dock: closing the dock leaves an open projector on its display. The controller
    // owns the program-ring request on behalf of every open projector, and EngineBridge counts
    // that interest together with the Preview dock's so neither can turn the ring off under the
    // other (docs/wip/ui-parity/PROJECTOR-OUTPUT.md).
    ProjectorOutputController {
        id: projectorOutput
        engineObject: engineBridge
    }

    // One window per open projector row. An Instantiator (not a Repeater) because a Window is not
    // an Item; rows are added and removed by the controller, so the window exists only while the
    // projector is open.
    Instantiator {
        model: projectorOutput.windows

        delegate: ProjectorWindow {
            controller: projectorOutput
            slot: model.slot
            projectorIndex: model.projectorIndex
            projectorId: model.projectorId
            targetLabel: model.targetLabel
            screenName: model.screenName
            screenFound: model.screenFound
            wantFullscreen: model.wantFullscreen
            wantOnTop: model.alwaysOnTop
            placementX: model.windowX
            placementY: model.windowY
            placementWidth: model.windowWidth
            placementHeight: model.windowHeight
            stateText: model.stateText
            reasonText: model.reasonText
            live: model.live
            sourceSize: model.sourceSize
        }

        onObjectAdded: function (index, object) {
            console.log("[projector] window created | slot", object ? object.slot : -1,
                        "| projector", object ? object.projectorIndex : -1)
        }

        onObjectRemoved: function (index, object) {
            // The Instantiator destroys the window itself; calling destroy() here is an
            // "indestructible object" error (verified with Qt 6.8's qml.exe).
            console.log("[projector] window removed | slot", object ? object.slot : -1)
        }
    }

    // Global hotkeys that address the Soundboard. `RegisterHotKey` has no
    // release event, so `pressed` is always true here; Hold pads keep their
    // own press/release path in the dock (documented remaining work).
    Connections {
        target: hotkeysBridge

        function onSoundboardPadRequested(padId, mode, pressed) {
            if (pressed) {
                soundboardPanel.triggerPad(padId)
                // RegisterHotKey delivers no key-up. A momentary (Hold) pad
                // would otherwise stay held forever; from a global key it is a
                // one-shot. Latch/toggle pads keep their own press behaviour.
                if (mode === "momentary")
                    soundboardPanel.releasePad(padId)
            } else {
                soundboardPanel.stopPad(padId)
            }
        }

        function onStopAllSoundsRequested() {
            soundboardPanel.stopAll()
        }

        function onActionExecuted(action, ok, detail) {
            console.log("[hotkeys] executed", action, ok ? "ok" : "not run", "|", detail)
        }
    }

    // Pre-flight fix actions are deliberately indirect: the bridge only names
    // the tab/path, and the shell opens Settings. Close the Pre-flight popup
    // first so two modal dialogs are never stacked.
    Connections {
        target: preflightBridge

        function onOpenSettingsRequested(tab) {
            preflightDialog.closeDialog()
            settingsDialog.openDialog()
            if (tab !== "")
                settingsDialog.selectTab(tab)
            console.log("[preflight] fix: opened Settings tab", tab)
        }

        function onFocusSettingRequested(path) {
            settingsDialog.openDialog()
            settingsDialog.jumpToPath(path)
            console.log("[preflight] fix: focused", path,
                        "| tab:", settingsDialog.activeTabId)
        }
    }
}
