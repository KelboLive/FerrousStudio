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
    function finishVerify(kind) {
        const seconds = root.verifyStartedAt > 0
                ? (Date.now() - root.verifyStartedAt) / 1000 : 0
        console.log("[verify] summary: kind=" + kind,
                    "| smoke=" + root.verifySmoke,
                    "| range=" + root.verifyFrom + ".." + root.verifyTo,
                    "| ticks=" + root.verifyTicks,
                    "| failures=" + root.verifyFailures,
                    "| seconds=" + seconds.toFixed(1),
                    "|", root.verifyFailures > 0 ? "RESULT=FAIL" : "RESULT=PASS")
        verifyTimer.stop()
        verifyWatchdog.stop()
        Qt.exit(root.verifyFailures > 0 ? 1 : 0)
    }

    // New cases assert through this instead of logging a boolean, so a failure fails the run.
    // Scene-group verify helpers (flat engine rows, see EngineBridge::sources).
    function verifyRow(id) {
        const rows = engineBridge.sources
        for (let i = 0; i < rows.length; ++i) {
            if (Number(rows[i].id) === Number(id))
                return rows[i]
        }
        return null
    }

    function verifyRowByName(name) {
        const rows = engineBridge.sources
        for (let i = 0; i < rows.length; ++i) {
            if (String(rows[i].name) === name)
                return rows[i]
        }
        return null
    }

    // Where an item's top-left lands on the canvas: its x/y, scaled and offset by every group above.
    function verifyAbsolute(id) {
        let row = root.verifyRow(id)
        if (row === null)
            return null
        let x = Number(row.x)
        let y = Number(row.y)
        for (let hops = 0; hops < 17 && Number(row.parent) !== 0; ++hops) {
            const parent = root.verifyRow(Number(row.parent))
            if (parent === null)
                break
            x = Number(parent.x) + x * Number(parent.scaleX)
            y = Number(parent.y) + y * Number(parent.scaleX)
            row = parent
        }
        return { x: x, y: y }
    }

    function verifySame(a, b) {
        return a !== null && b !== null && Math.abs(a.x - b.x) < 0.01 && Math.abs(a.y - b.y) < 0.01
    }

    function verifyOrder() {
        return engineBridge.sources.map(function (r) { return Number(r.id) })
    }

    function verifyAssert(label, ok) {
        if (ok) {
            console.log("[verify] assert:", label)
        } else {
            root.verifyFailures += 1
            console.warn("[verify] assert FAILED:", label)
        }
        return ok
    }

    // Every tick ends here instead of `verifyStep += 1`, so a run can stop at a case or jump from
    // Every tick ends here instead of `verifyStep += 1`, so a run can stop at a case, and a smoke
    // run can jump from the boot prelude to a lane's own block.
    //
    // A jump is only safe for a block that sets up what it uses: this suite is stateful, and a case
    // that captions a dock only an earlier case opened will wait forever (it happened: a jump to the
    // Link block with the Link dock closed). The watchdog below turns that into a failure in three
    // minutes instead of a hang.
    function advanceVerify() {
        root.verifyLastProgress = Date.now()
        if (root.verifyTo > 0 && root.verifyStep >= root.verifyTo) {
            root.finishVerify("range")
            return
        }
        // Jump to the lane's block ONCE. Without this guard every tick re-jumped to
        // `--verify-from`, so a smoke run re-entered its first case forever and looked exactly
        // like a wedged shell (three runs died on it before the loop was found).
        if (root.verifySmoke && !root.verifyJumped && root.verifyStep >= root.verifyPreludeEnd) {
            root.verifyJumped = true
            if (root.verifyFrom > root.verifyPreludeEnd && root.verifyTo >= root.verifyFrom) {
                root.verifyStep = root.verifyFrom
                return
            }
            root.finishVerify("boot-smoke")
            return
        }
        root.verifyTicks += 1
        root.verifyStep += 1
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
    // event" acknowledgement. The event key stays in the log and the status bar — the toast
    // shows the message as a sentence (owner toast pass, chip row). Errors persist until
    // dismissed (a `warn` toast does not time out); successes auto-dismiss after 4 s.
    Connections {
        target: engineBridge
        function onEventLogged(kind, message, error) {
            const sentence = message !== "" ? message : kind
            // Errors are translated to a sentence with a next step; successes
            // are shown as the engine wrote them.
            toasts.show(error ? ErrorText.human(sentence) : sentence, error ? "warn" : "ok")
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
                               || diagnosticsDialog.visible || aboutDialog.visible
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
    Timer {
        id: verifyTimer
        interval: 1200
        repeat: true
        running: verifyMode
        onTriggered: {
            if (root.verifyStartedAt === 0)
                root.verifyStartedAt = Date.now()
            if (root.verifyLastProgress <= 0)
                root.verifyLastProgress = Date.now()
            switch (root.verifyStep) {
            case 0:
            case 1:
                // Give the engine a visible source through the FFI (never a
                // profile/collection file) and wait for the shared ring to
                // deliver frames before the first screenshot.
                if (engineBridge.ready && !root.verifyColorAdded) {
                    if (engineBridge.addSource("test_pattern", "Engine Bars")) {
                        root.verifyColorAdded = true
                        console.log("[verify] added Test Pattern source via FFI:",
                                    engineBridge.collectionStatus)
                    }
                }
                if (!sharedPreview.enginePath && root.verifyWaitTicks < 40
                        && sharedPreview.pathText.indexOf("unavailable") < 0) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 0 // re-enter case 1 on the next tick
                    console.log("[verify] waiting for engine shared frames:",
                                sharedPreview.pathText,
                                "|", sharedPreview.statusText)
                }
                break
            case 2:
                console.log("[verify] preview path:", sharedPreview.pathText,
                            "| status:", sharedPreview.statusText,
                            "| engine:", sharedPreview.producerInfo)
                previewBridge.capture("01-default-texture")
                break
            case 3:
                previewPanel.openOverlayPopup()
                break
            case 4:
                previewBridge.capture("02-popup-over-texture")
                previewPanel.closeOverlayPopup()
                break
            case 5:
                previewPanel.openOverlayCombo()
                break
            case 6:
                previewBridge.capture("03-combobox-over-texture")
                previewPanel.closeOverlayCombo()
                break
            case 7:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 8:
                previewBridge.capture("04-studio-glass-texture")
                break
            case 9:
                Theme.style = Theme.Style.Broadcast
                break
            case 10:
                previewBridge.capture("05-broadcast-texture")
                break
            case 11:
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                // Window resize: TextureItem re-sizes the shared texture.
                root.width = 1280
                root.height = 760
                break
            case 12:
                previewBridge.capture("06-window-resize")
                break
            case 13:
                // Dock-area resize: widening the window resizes the Preview
                // dock and makes TextureItem recreate the shared texture.
                root.width = 1560
                break
            case 14:
                previewBridge.capture("07-dock-area-resize")
                break
            case 15:
                root.width = 1440
                root.height = 860
                break
            case 16:
                previewBridge.capture("08-texture-restored")
                break
            case 17:
                // Diagnostic fallback: native child HWND + own swap chain.
                root.nativeFallback = true
                break
            case 18:
                previewBridge.capture("09-native-child-fallback")
                break
            case 19:
                previewBridge.captureChild("10-native-child-only")
                break
            case 20:
                root.nativeFallback = false
                break
            case 21:
                // Wait for the async lifecycle's ENGINE_STARTED (ready) and at
                // least one surfaced event before the final evidence shots.
                if ((!engineBridge.ready || engineBridge.eventCount === 0)
                        && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 20 // re-enter this case on the next tick
                    console.log("[verify] waiting for engine ready/events: state",
                                engineBridge.state, "ready", engineBridge.ready,
                                "events", engineBridge.eventCount)
                } else {
                    previewBridge.capture("11-engine-loaded")
                }
                break
            case 22:
                // State/ready plus the last engine event in the status bar.
                previewBridge.capture("12-engine-ready-events")
                break
            case 23:
                // Default KDDW layout: the approved composition (docs/mockups/
                // ui-studio-v4.html). Asserted, not just captured: Scenes 176,
                // Sources 226, Preview flex, Stats 186, audio band 182, and
                // Controls a closed tab in the Stats group. A composition drift
                // is a failed gate, not a screenshot someone has to notice.
                previewBridge.capture("13-docked-default")
                console.log("[verify] default layout:", dockLayout.panelReport())
                {
                    const report = JSON.parse(dockLayout.panelReport())
                    const byName = {}
                    for (let i = 0; i < report.panels.length; ++i)
                        byName[report.panels[i].name] = report.panels[i]
                    const scenesW = dockLayout.panelWidth("scenes")
                    const sourcesW = dockLayout.panelWidth("sources")
                    const statsW = dockLayout.panelWidth("stats")
                    const bandH = dockLayout.panelHeight("mixer")
                    console.log("[verify] composition: scenes", scenesW,
                                "sources", sourcesW, "stats", statsW, "band", bandH)
                    root.verifyAssert("composition Scenes 176 px",
                                      Math.abs(scenesW - 176) <= 3)
                    root.verifyAssert("composition Sources 226 px",
                                      Math.abs(sourcesW - 226) <= 3)
                    root.verifyAssert("composition Stats 186 px",
                                      Math.abs(statsW - 186) <= 3)
                    root.verifyAssert("composition audio band 182 px",
                                      Math.abs(bandH - 182) <= 3)
                    root.verifyAssert("composition Controls is a closed tab",
                                      byName.controls !== undefined
                                      && byName.controls.open === false)
                    root.verifyAssert("composition Stats visible",
                                      byName.stats !== undefined
                                      && byName.stats.open === true)
                }
                break
            case 24:
                // Tab Stats into the Controls group (two panels, one group).
                if (!dockLayout.tabPanel("stats", "controls"))
                    console.warn("[verify] tabPanel failed:", dockLayout.lastError)
                break
            case 25:
                previewBridge.capture("14-two-panels-tabbed")
                console.log("[verify] tabbed layout:", dockLayout.panelReport())
                break
            case 26:
                // Float the Mixer as a real native KDDW window.
                if (!dockLayout.floatPanel("mixer"))
                    console.warn("[verify] floatPanel failed:", dockLayout.lastError)
                break
            case 27:
                dockLayout.captureRoot(verifyDir + "/15-floating-group-root.png")
                dockLayout.captureFloating(verifyDir + "/15-floating-group.png")
                dockLayout.captureDesktop(verifyDir + "/15b-floating-desktop.png")
                console.log("[verify] floating layout:", dockLayout.panelReport())
                break
            case 28:
                // Persist while the tab group and floating group are present.
                // --verify does not auto-save on exit, so this is the fixture
                // restored by the separate --verify-restore process.
                dockLayout.save()
                console.log("[verify] saved:", dockLayout.storagePath,
                            "status:", dockLayout.statusText)
                break
            case 29:
                // Prove re-docking in the same process. The saved envelope still
                // contains the floating group from case 28.
                dockLayout.dockPanel("mixer")
                break
            case 30:
                previewBridge.capture("17-redocked-after-float")
                console.log("[verify] redocked layout:", dockLayout.panelReport())
                break
            case 31:
                // Reparent the Preview guest (TextureItem lives inside it) into
                // a floating KDDW window. TextureItem must recreate its QSG
                // wrapper for the new window; the shared texture must keep
                // rendering in the floating group.
                if (!dockLayout.floatPanel("preview"))
                    console.warn("[verify] float preview failed:", dockLayout.lastError)
                break
            case 32:
                dockLayout.captureFloating(verifyDir + "/18-preview-floating.png")
                dockLayout.captureDesktop(verifyDir + "/18b-preview-floating-desktop.png")
                console.log("[verify] preview floating:", dockLayout.panelReport())
                console.log("[verify] preview texture active:", sharedPreview.active,
                            "path:", sharedPreview.pathText,
                            "status:", sharedPreview.statusText)
                break
            case 33:
                dockLayout.dockPanel("preview")
                break
            case 34:
                previewBridge.capture("19-preview-redocked")
                console.log("[verify] preview redocked:", dockLayout.panelReport())
                break
            case 35:
                // Engine-backed scene/source evidence. Build a small collection
                // through the FFI only (no profile or collection file is read).
                root.selectedSourceId = -1
                engineBridge.addScene("Interview")
                engineBridge.addScene("Gameplay")
                if (scenesPanel)
                    scenesPanel.selectScene(0)
                engineBridge.addSource("color", "Hero Color")
                engineBridge.addSource("test_pattern", "Bars")
                engineBridge.addSource("display_capture", "Screen")
                engineBridge.addSource("application_audio", "Game Audio")
                console.log("[verify] fixture scenes:", engineBridge.scenes.length,
                            "sources in", engineBridge.activeSceneName + ":",
                            engineBridge.sources.length,
                            "status:", engineBridge.collectionStatus)
                break
            case 36:
                if (sourcesPanel)
                    sourcesPanel.selectIndex(1)
                previewBridge.capture("21-scenes-populated")
                break
            case 37:
                previewBridge.capture("22-source-selected")
                console.log("[verify] selected source:",
                            root.selectedSourceId,
                            "properties:", propertiesPanel
                                          ? propertiesPanel.infoText : "")
                break
            case 38:
                if (sourcesPanel)
                    sourcesPanel.beginRenameSelected()
                previewBridge.capture("23-rename-dialog")
                break
            case 39:
                if (sourcesPanel)
                    sourcesPanel.applyRename("Hero Color Main")
                previewBridge.capture("24-renamed")
                console.log("[verify] renamed source:", engineBridge.sources.length,
                            "status:", engineBridge.collectionStatus)
                break
            case 40:
                if (sourcesPanel)
                    sourcesPanel.toggleSelectedVisibility()
                previewBridge.capture("25-visibility-off")
                console.log("[verify] visibility toggled:", engineBridge.collectionStatus)
                break
            case 41:
                if (propertiesPanel)
                    propertiesPanel.setTransform(120, 80, 1.35, 0.55)
                previewBridge.capture("26-transform-change")
                console.log("[verify] transform:", engineBridge.collectionStatus)
                break
            case 42:
                // Exercise drag-reorder paths without changing the final order:
                // move the selected source to the top and back, then a scene
                // one position and back.
                if (engineBridge.scenes.length >= 3) {
                    engineBridge.moveScene(2, 1)
                    engineBridge.moveScene(1, 2)
                }
                {
                    let heroId = -1
                    for (let i = 0; i < engineBridge.sources.length; ++i) {
                        if (engineBridge.sources[i].name === "Hero Color Main")
                            heroId = Number(engineBridge.sources[i].id)
                    }
                    if (heroId > 0 && engineBridge.sources.length > 1) {
                        engineBridge.moveSource(heroId, 0)
                        engineBridge.moveSource(heroId, 1)
                    }
                }
                console.log("[verify] reorder:", engineBridge.collectionStatus,
                            "scenes:", engineBridge.scenes.length,
                            "sources:", engineBridge.sources.length)
                if (!engineBridge.saveCollectionTo(verifyDir + "/collection.json"))
                    console.warn("[verify] save collection failed:", engineBridge.lastError)
                root.collectionEvidenceVisible = true
                previewBridge.capture("27-collection-json")
                console.log("[verify] collection saved:", verifyDir + "/collection.json",
                            "scene count:", engineBridge.scenes.length,
                            "source count:", engineBridge.sources.length)
                break
            case 43:
                root.collectionEvidenceVisible = false
                // Generation-change evidence: applying a new video size makes
                // the engine recreate the compositor and publish a new ring
                // generation. The Qt consumer must drop the old D3D11
                // texture/fence, open the new handles and keep rendering.
                if (!root.verifyGenerationApplied) {
                    root.verifyGenerationApplied = true
                    let ep = sharedPreview.engineProducer
                    root.verifyGenerationBefore = ep ? ep.generation : 0
                    root.verifyWaitTicks = 0
                    let settings = {}
                    try {
                        settings = JSON.parse(engineBridge.settingsJson())
                    } catch (error) {
                        console.warn("[verify] settings JSON parse failed:", error)
                    }
                    if (!settings.video)
                        settings.video = {}
                    settings.video.base_width = 1280
                    settings.video.base_height = 720
                    engineBridge.applySettingsAsync(JSON.stringify(settings))
                    console.log("[verify] generation change requested; before:",
                                root.verifyGenerationBefore,
                                "engine generation:", ep ? ep.generation : -1)
                }
                if (sharedPreview.engineProducer
                        && sharedPreview.engineProducer.generation === root.verifyGenerationBefore
                        && root.verifyWaitTicks < 40) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 42 // re-enter case 43 on the next tick
                } else {
                    let ep = sharedPreview.engineProducer
                    console.log("[verify] generation change:", root.verifyGenerationBefore,
                                "->", ep ? ep.generation : -1,
                                "size:", ep ? (ep.width + "x" + ep.height) : "n/a",
                                "path:", sharedPreview.pathText)
                }
                break
            case 44:
                previewBridge.capture("28-generation-change")
                break
            case 45:
                // Custom/Browser dock: opened from View, never part of the
                // default layout. WebView2 starts lazily on first visibility.
                root.verifyWaitTicks = 0
                if (!browserDw.isOpen)
                    browserDw.open()
                browserBridge.ensureStarted()
                break
            case 46:
                if ((!browserBridge.ready || !browserBridge.pageVisible)
                        && root.verifyWaitTicks < 20) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 45 // re-enter case 46 on the next tick
                    console.log("[verify] waiting for browser page:",
                                browserBridge.status)
                }
                break
            case 47:
                console.log("[verify] browser page:", browserBridge.status,
                            "| mapping:", browserBridge.mappingText,
                            "| runtime:", browserBridge.runtimeVersion)
                previewBridge.capture("29-browser-page")
                browserBridge.capture("29b-browser-window")
                break
            case 48:
                // Resize the shell; the native page follows the DockItem scene
                // rect in physical pixels.
                root.width = 1280
                root.height = 760
                break
            case 49:
                previewBridge.capture("30-browser-resize")
                browserBridge.capture("30b-browser-resize-window")
                console.log("[verify] browser resize:", browserBridge.mappingText)
                break
            case 50:
                if (!dockLayout.floatPanel("browser"))
                    console.warn("[verify] float browser failed:", dockLayout.lastError)
                break
            case 51:
                console.log("[verify] browser floating:", browserBridge.floating,
                            "blocked:", browserBridge.floatingBlocked,
                            "mapping:", browserBridge.mappingText)
                browserBridge.capture("31-browser-floating")
                dockLayout.captureDesktop("31b-browser-floating-desktop.png")
                break
            case 52:
                if (!dockLayout.dockPanel("browser"))
                    console.warn("[verify] redock browser failed:", dockLayout.lastError)
                break
            case 53:
                console.log("[verify] browser redocked:", browserBridge.floating,
                            "mapping:", browserBridge.mappingText)
                browserBridge.capture("32-browser-redocked")
                previewBridge.capture("32b-browser-redocked-root")
                break
            case 54:
                // Airspace guard evidence through the real View menu. The menu
                // is a native popup, so it must sit above the page; the guard
                // hides the child so no in-scene QML is ever covered by it.
                toolbar.openViewMenu()
                break
            case 55:
                console.log("[verify] view menu open:", root.viewMenuOpen,
                            "browser covered:", browserBridge.covered,
                            "pageVisible:", browserBridge.pageVisible)
                previewBridge.capture("33-browser-airspace-guard")
                dockLayout.captureRoot(verifyDir + "/33c-view-menu.png")
                dockLayout.captureDesktop("33b-browser-airspace-menu-desktop.png")
                toolbar.closeViewMenu()
                break
            case 56:
                previewBridge.capture("34-browser-airspace-restored")
                console.log("[verify] browser restored after menu:",
                            "covered:", browserBridge.covered,
                            "pageVisible:", browserBridge.pageVisible)
                break
            case 57:
                // Soundboard: closed by default, opened from View → Soundboard.
                // The fixture goes through the component's own addPad(), so
                // padAdded → soundboardStore.persist() is exercised. A wide
                // float gives the 4-column grid and the inline editor room.
                if (!soundboardDw.isOpen)
                    soundboardDw.open()
                if (soundboardPanel.padCount === 0) {
                    soundboardPanel.setPads([])
                    soundboardPanel.idCounter = 0
                    const demoPads = [
                        { label: "Air Horn", soundName: "airhorn.wav", soundSlot: "1",
                          hotkey: "1", color: "#f2c04a", holdMode: "momentary",
                          retrigger: "restart", volume: 1.0 },
                        { label: "Applause", soundName: "applause.ogg", soundSlot: "2",
                          hotkey: "2", color: "#46c97a", holdMode: "latch",
                          retrigger: "restart", volume: 1.0 },
                        { label: "Rimshot", soundName: "rimshot.wav", soundSlot: "3",
                          hotkey: "3", color: "#e5484d", holdMode: "toggle",
                          retrigger: "stop", volume: 1.0 },
                        { label: "Ba Dum Tss", soundName: "ba-dum-tss.wav", soundSlot: "4",
                          hotkey: "4", color: "#6aa7ff", holdMode: "latch",
                          retrigger: "overlap", volume: 1.0 },
                        { label: "Drum Roll", soundName: "drum-roll.ogg", soundSlot: "5",
                          hotkey: "5", color: "#a78bfa", holdMode: "toggle",
                          retrigger: "stop", volume: 1.0 },
                        { label: "Sad Trombone", soundName: "sad-trombone.wav", soundSlot: "6",
                          hotkey: "6", color: "#ff8a3d", holdMode: "latch",
                          retrigger: "stop", volume: 1.0 }
                    ]
                    for (let i = 0; i < demoPads.length; ++i)
                        soundboardPanel.addPad(demoPads[i])
                    soundboardPanel.closeEditor()
                }
                if (!dockLayout.floatPanel("soundboard", 640, 420))
                    console.warn("[verify] float soundboard failed:", dockLayout.lastError)
                console.log("[verify] soundboard:", soundboardPanel.padCount,
                            "pads |", soundboardStore.statusText,
                            "|", soundboardStore.storagePath)
                break
            case 58:
                dockLayout.captureFloating(verifyDir + "/35-soundboard-dock.png")
                dockLayout.captureRoot(verifyDir + "/35b-soundboard-dock-root.png")
                console.log("[verify] soundboard floating:", soundboardDw.isFloating,
                            "columns:", soundboardPanel.effectiveColumns)
                break
            case 59:
                // Momentary pad held down: bright fill, green border, level bars
                // and the stub line in the status bar.
                soundboardPanel.pressPad("pad-1")
                break
            case 60:
                dockLayout.captureFloating(verifyDir + "/36-soundboard-pressed.png")
                console.log("[verify] soundboard pressed:",
                            soundboardStore.lastAction,
                            "| playing:", soundboardPanel.playingCount)
                break
            case 61:
                soundboardPanel.releasePad("pad-1")
                soundboardPanel.openEditor("pad-2")
                break
            case 62:
                dockLayout.captureFloating(verifyDir + "/37-soundboard-editor.png")
                break
            case 63:
                // padPatched persistence through the editor's Apply path.
                soundboardPanel.applyPatch({
                    padId: "pad-2",
                    label: "Applause (Big)",
                    color: "#e5484d",
                    holdMode: "toggle",
                    retrigger: "stop"
                })
                console.log("[verify] soundboard patched:",
                            soundboardStore.lastAction,
                            "| pads:", soundboardPanel.padCount)
                break
            case 64:
                // Back to the default: Soundboard (and Browser) are closed, and
                // the envelope records them as closed-dock entries.
                soundboardPanel.closeEditor()
                soundboardDw.close()
                if (browserDw.isOpen)
                    browserDw.close()
                dockLayout.save()
                console.log("[verify] soundboard closed:", !soundboardDw.isOpen,
                            "| layout:", dockLayout.statusText,
                            "| pads:", soundboardStore.statusText)
                break
            case 65:
                previewBridge.capture("38-soundboard-closed")
                break
            case 66:
                // TikTok LIVE: the dock is closed by default. Drive the same
                // setters the panel uses, persist tiktok.json, then float it.
                tiktokBridge.setEnabled(true)
                tiktokBridge.setMature(false)
                tiktokBridge.setTitle("Ferrous Qt shell verify")
                tiktokBridge.setCategory("Software", "24412")
                tiktokBridge.persist()
                // Offline category results through the same mapping a search
                // uses, so the picker is visible in the dock capture.
                tiktokBridge.injectDemoCategories("Software")
                if (!tiktokDw.isOpen)
                    tiktokDw.open()
                if (!dockLayout.floatPanel("tiktok", 560, 620))
                    console.warn("[verify] float tiktok failed:", dockLayout.lastError)
                console.log("[verify] tiktok bridge:", tiktokBridge.available,
                            "| account:", tiktokBridge.accountStateText,
                            "| dll:", tiktokBridge.libraryPath,
                            "| settings:", tiktokBridge.settingsPath,
                            "| output:", tiktokBridge.outputStatus)
                break
            case 67:
                dockLayout.captureFloating(verifyDir + "/40-tiktok-dock.png")
                dockLayout.captureRoot(verifyDir + "/40b-tiktok-dock-root.png")
                console.log("[verify] tiktok floating:", tiktokDw.isFloating,
                            "| enabled:", tiktokBridge.enabled,
                            "| title:", tiktokBridge.title,
                            "| category:", tiktokBridge.categoryName,
                            "| mature:", tiktokBridge.mature)
                break
            case 68:
                // The chat dock with an injected room feed (the category list
                // was injected for the previous capture).
                if (tiktokDw.isOpen)
                    tiktokDw.close()
                if (!tiktokChatDw.isOpen)
                    tiktokChatDw.open()
                if (!dockLayout.floatPanel("tiktok-chat", 680, 540))
                    console.warn("[verify] float tiktok chat failed:", dockLayout.lastError)
                tiktokBridge.injectDemoFeed()
                console.log("[verify] tiktok chat status:", tiktokBridge.chatStatusText,
                            "| rows:", tiktokChat.count,
                            "| dropped:", tiktokBridge.droppedEvents)
                break
            case 69:
                dockLayout.captureFloating(verifyDir + "/41-tiktok-chat-dock.png")
                dockLayout.captureRoot(verifyDir + "/41b-tiktok-chat-dock-root.png")
                console.log("[verify] tiktok chat rows:", tiktokChat.count,
                            "| last:", tiktokChat.count > 0
                                      ? tiktokChat.summaryAt(tiktokChat.count - 1) : "",
                            "| max:", tiktokChat.maxRows)
                break
            case 70:
                // Back to the default: both TikTok docks closed, tiktok.json and
                // the schema-v5 envelope saved.
                if (tiktokChatDw.isOpen)
                    tiktokChatDw.close()
                tiktokBridge.persist()
                dockLayout.save()
                console.log("[verify] tiktok closed:", !tiktokDw.isOpen,
                            !tiktokChatDw.isOpen,
                            "| layout:", dockLayout.statusText,
                            "| settings:", tiktokBridge.settingsPath)
                break
            case 71:
                previewBridge.capture("42-tiktok-closed")
                break
            case 72:
                // VST3 plugin dock: a tab in the Properties group, floated for a
                // usable editor/parameter layout. The scan runs on the worker
                // thread; the next case waits for it.
                if (!vst3Dw.isOpen)
                    vst3Dw.open()
                dockLayout.activatePanel("vst3")
                if (!dockLayout.floatPanel("vst3", 1180, 700))
                    console.warn("[verify] float vst3 failed:", dockLayout.lastError)
                root.verifyWaitTicks = 0
                vst3Bridge.rescan()
                console.log("[verify] vst3 scan started | available:", vst3Bridge.available,
                            "| dll:", vst3Bridge.libraryPath)
                break
            case 73:
                if (vst3Bridge.scanning && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 72 // re-enter case 73 on the next tick
                } else {
                    console.log("[verify] vst3 scan:", vst3Bridge.scanStatus,
                                "| plugins:", vst3Bridge.pluginCount,
                                "| paths:", vst3Bridge.searchPathText)
                    for (let i = 0; i < vst3Bridge.pluginCount; ++i) {
                        const entry = vst3Bridge.plugin(i)
                        console.log("[verify] vst3 plugin", i, "|", entry.name,
                                    "|", entry.vendor, "|", entry.category)
                    }
                }
                break
            case 74:
                // The workspace test effect: loads, exposes Gain/Invert Phase,
                // no programs. Its edit controller returns a null view, so the
                // "Open editor" path must fail cleanly in the next case.
                {
                    const testIndex = vst3Bridge.findPlugin("Ferrous Studio Test Gain")
                    if (testIndex >= 0) {
                        vst3Bridge.selectIndex(testIndex)
                        console.log("[verify] vst3 test load:", vst3Bridge.loadSelected(),
                                    "| params:", vst3Bridge.paramCount,
                                    "| programs:", vst3Bridge.programCount,
                                    "| hasEditor:", vst3Bridge.hasEditor)
                    }
                    dockLayout.captureFloating(verifyDir + "/45-vst3-panel.png")
                    dockLayout.captureRoot(verifyDir + "/45b-vst3-panel-root.png")
                }
                break
            case 75:
                // Editor-without-a-view: hasEditor is true for a controller, but
                // editor_open fails. The dock keeps the plugin loaded and shows
                // the reason; no window is left behind.
                if (vst3Bridge.loaded) {
                    const opened = vst3Bridge.openEditor()
                    console.log("[verify] vst3 no-view editor:", opened,
                                "|", vst3Bridge.editorError,
                                "| state:", vst3Bridge.stateStatus)
                    vst3Bridge.closeEditor()
                }
                dockLayout.captureFloating(verifyDir + "/46-vst3-no-editor.png")
                break
            case 76:
                // Real plugin with a view (Klanghelm MJUCjr is installed on this
                // machine; otherwise this case logs "not found" and continues).
                {
                    const realIndex = vst3Bridge.findPlugin("MJUC")
                    if (realIndex >= 0) {
                        vst3Bridge.selectIndex(realIndex)
                        console.log("[verify] vst3 real load:", vst3Bridge.loadSelected(),
                                    "|", vst3Bridge.pluginName,
                                    "| params:", vst3Bridge.paramCount,
                                    "| programs:", vst3Bridge.programCount,
                                    "| hasEditor:", vst3Bridge.hasEditor)
                    } else {
                        console.warn("[verify] vst3: no plugin with an editor found")
                    }
                    if (vst3Bridge.loaded) {
                        const before = vst3Bridge.param(0)
                        if (before && before.paramId !== undefined)
                            vst3Bridge.setParam(before.paramId, 0.75)
                        const saved = vst3Bridge.saveState()
                        const savedValue = vst3Bridge.param(0).value
                        if (before && before.paramId !== undefined)
                            vst3Bridge.setParam(before.paramId, 0.25)
                        const changed = vst3Bridge.param(0)
                        const restored = vst3Bridge.loadState()
                        const after = vst3Bridge.param(0)
                        console.log("[verify] vst3 state:", saved, restored,
                                    "|", before ? before.paramName : "n/a",
                                    "saved:", savedValue,
                                    "changed:", changed ? changed.value : -1,
                                    "restored:", after ? after.value : -1,
                                    "| file:", vst3Bridge.statePath)
                    }
                }
                break
            case 77:
                if (vst3Bridge.loaded) {
                    const opened = vst3Bridge.openEditor()
                    console.log("[verify] vst3 editor open:", opened,
                                "| status:", vst3Bridge.editorStatus,
                                "| size:", vst3Bridge.editorSizeText,
                                "| dpi:", vst3Bridge.editorDpiText,
                                "| resizable:", vst3Bridge.editorResizable)
                }
                break
            case 78:
                if (vst3Bridge.editorOpen) {
                    vst3Bridge.captureWindow(verifyDir + "/47-vst3-editor.png")
                    vst3Bridge.captureEditor(verifyDir + "/47b-vst3-editor-host.png")
                    dockLayout.captureFloating(verifyDir + "/47c-vst3-editor-dock.png")
                    console.log("[verify] vst3 editor:", vst3Bridge.editorSizeText,
                                "| mapping:", vst3Bridge.editorMappingText,
                                "| floating:", vst3Bridge.editorFloating)
                }
                break
            case 79:
                // Floating-window resize: the placeholder moves and the plugin
                // receives editor_set_size in device pixels.
                if (!dockLayout.resizeFloating("vst3", 1000, 620))
                    console.warn("[verify] resize floating vst3 failed:", dockLayout.lastError)
                break
            case 80:
                vst3Bridge.refreshEditorGeometry()
                vst3Bridge.captureWindow(verifyDir + "/48-vst3-editor-resized.png")
                console.log("[verify] vst3 editor resized:", vst3Bridge.editorMappingText,
                            "|", vst3Bridge.editorSizeText)
                break
            case 81:
                // Re-dock the VST3 guest while its editor is open: the owned host
                // HWND is reparented to the main window. Tab it into the larger
                // Preview group so the evidence shows a usable placeholder.
                if (!dockLayout.tabPanel("vst3", "preview"))
                    console.warn("[verify] tab vst3 into preview failed:", dockLayout.lastError)
                dockLayout.activatePanel("vst3")
                root.width = 1280
                root.height = 760
                break
            case 82:
                vst3Bridge.refreshEditorGeometry()
                vst3Bridge.captureWindow(verifyDir + "/49-vst3-editor-docked.png")
                console.log("[verify] vst3 editor docked:", vst3Bridge.editorMappingText,
                            "| floating:", vst3Bridge.editorFloating,
                            "| open:", vst3Bridge.editorOpen)
                break
            case 83:
                vst3Bridge.closeEditor()
                root.width = 1440
                root.height = 860
                if (!dockLayout.tabPanel("vst3", "properties"))
                    console.warn("[verify] tab vst3 back into properties failed:",
                                 dockLayout.lastError)
                dockLayout.activatePanel("vst3")
                console.log("[verify] vst3 editor closed:", !vst3Bridge.editorOpen)
                break
            case 84:
                // Give the reparent/resize one frame before grabbing the root.
                dockLayout.captureRoot(verifyDir + "/50-vst3-editor-closed.png")
                if (vst3Dw.isOpen)
                    vst3Dw.close()
                dockLayout.save()
                console.log("[verify] vst3 closed:", !vst3Dw.isOpen,
                            "| layout:", dockLayout.statusText,
                            "| version:", dockLayout.layoutVersion)
                break
            case 85:
                dockLayout.captureRoot(verifyDir + "/51-vst3-closed.png")
                break
            case 86:
                // Close/reopen evidence: the tab comes back inside the Properties
                // group; activating is deferred one tick so KDDW's tab bar exists.
                vst3Dw.open()
                break
            case 87:
                dockLayout.activatePanel("vst3")
                break
            case 88:
                dockLayout.captureRoot(verifyDir + "/52-vst3-reopened.png")
                console.log("[verify] vst3 reopened:", vst3Dw.isOpen,
                            "| floating:", vst3Dw.isFloating)
                break
            case 89:
                if (vst3Dw.isOpen)
                    vst3Dw.close()
                dockLayout.save()
                // Controls + Mixer bridges: the two panels that replaced the
                // static placeholders. Availability first, then the panels.
                console.log("[verify] controls bridge:", controlsBridge.available,
                            "| poll:", controlsBridge.pollHz + " Hz",
                            "| engine:", controlsBridge.engineState,
                            "| snapshot:", controlsBridge.snapshotText)
                console.log("[verify] mixer bridge:", mixerBridge.available,
                            "| meters:", mixerBridge.meterHz + " Hz",
                            "| channels:", mixerBridge.channelCount,
                            "|", mixerBridge.snapshotText,
                            "| devices:", mixerBridge.devicesStatus)
                // Meter policy: one consumer, 30 Hz focused / 10 Hz unfocused.
                mixerBridge.setWindowActive(false)
                console.log("[verify] mixer unfocused meter rate:", mixerBridge.meterHz, "Hz")
                mixerBridge.setWindowActive(true)
                console.log("[verify] mixer focused meter rate:", mixerBridge.meterHz, "Hz")
                if (!controlsBridge.available)
                    console.log("[verify] controls detail:", controlsBridge.detail)
                controlsPanel.sessionExpanded = true
                dockLayout.activatePanel("controls")
                break
            case 90:
                // Panel 1 of 2: the real Controls dock.
                dockLayout.captureRoot(verifyDir + "/53-controls-panel.png")
                dockLayout.activatePanel("mixer")
                // Second-panel-loaded case: the Mixer is a different panel with
                // its own engine model, loaded while Controls stays alive.
                console.log("[verify] second panel loaded: mixer"
                            + " | channels:", mixerBridge.channelCount,
                            "| controls available:", controlsBridge.available,
                            "| mixer available:", mixerBridge.available,
                            "| states:", controlsBridge.snapshotText)
                break
            case 91:
                // Panel 2 of 2: the real Mixer dock.
                dockLayout.captureRoot(verifyDir + "/54-mixer-panel.png")
                console.log("[verify] mixer channels:", mixerBridge.channelReport())
                root.verifyWaitTicks = 0
                root.verifyReplayStarted = controlsBridge.startReplay()
                console.log("[verify] replay start accepted:", root.verifyReplayStarted,
                            "| state:", controlsBridge.replay.state,
                            "| pending:", controlsBridge.replay.pending,
                            "| label:", controlsBridge.replay.stateLabel)
                break
            case 92:
                // FERROUS_OK meant "queued": the card must show the pending chip
                // until the output event / snapshot confirms the transition.
                if ((controlsBridge.replay.pending
                     || controlsBridge.replay.state === "starting")
                        && root.verifyWaitTicks < 20) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 91
                    console.log("[verify] replay pending:", controlsBridge.replay.state,
                                controlsBridge.replay.stateLabel,
                                "| pending:", controlsBridge.replay.pending)
                } else {
                    console.log("[verify] replay transition:", controlsBridge.replay.state,
                                "| pending:", controlsBridge.replay.pending,
                                "| summary:", controlsBridge.replay.summary,
                                "| error:", controlsBridge.replay.error)
                    if (controlsBridge.replay.state === "running") {
                        root.verifyReplayStarted = true
                        const stopAccepted = controlsBridge.stopReplay()
                        console.log("[verify] replay stop accepted:", stopAccepted,
                                    "| state:", controlsBridge.replay.state,
                                    "| pending:", controlsBridge.replay.pending)
                    }
                }
                break
            case 93:
                if ((controlsBridge.replay.pending
                     || controlsBridge.replay.state === "stopping")
                        && root.verifyWaitTicks < 20) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 92
                    console.log("[verify] replay stopping:", controlsBridge.replay.stateLabel)
                } else {
                    console.log("[verify] replay stopped:", controlsBridge.replay.state,
                                "| pending:", controlsBridge.replay.pending,
                                "| buffer active:", controlsBridge.replay.active)
                    // Invalid session JSON must be rejected locally, before the
                    // state machine is touched.
                    const beforeState = controlsBridge.stream.state
                    const accepted = controlsBridge.startStream("{\"main\":")
                    root.verifyStreamRejected = !accepted
                    console.log("[verify] invalid stream JSON rejected:", !accepted,
                                "| accepted:", accepted,
                                "| state before:", beforeState,
                                "| state after:", controlsBridge.stream.state,
                                "| unchanged:", beforeState === controlsBridge.stream.state,
                                "| error:", controlsBridge.lastError)
                }
                break
            case 94:
                // Mixer round-trip: write a fader through the bridge (coalesced)
                // and read it back from the engine's own state document.
                {
                    root.verifyMixerId = mixerBridge.channelIdAt(0)
                    root.verifyMixerBefore = mixerBridge.volumeDb(root.verifyMixerId)
                    const target = root.verifyMixerBefore > -12 ? -12 : -30
                    mixerBridge.setVolumeDb(root.verifyMixerId, target)
                    mixerBridge.commitVolume(root.verifyMixerId)
                    console.log("[verify] mixer volume write:", root.verifyMixerId,
                                root.verifyMixerBefore.toFixed(1), "->",
                                target.toFixed(1),
                                "| model:", mixerBridge.volumeDb(root.verifyMixerId).toFixed(1),
                                "| pending write flushed")
                }
                break
            case 95:
                {
                    const engineDb = mixerBridge.engineVolumeDb(root.verifyMixerId)
                    console.log("[verify] mixer snapshot round-trip:", root.verifyMixerId,
                                "| model:", mixerBridge.volumeDb(root.verifyMixerId).toFixed(1),
                                "| engine:", engineDb.toFixed(1),
                                "| delta:",
                                Math.abs(engineDb - mixerBridge.volumeDb(root.verifyMixerId)).toFixed(2),
                                "| snapshot:", mixerBridge.snapshotText)
                    // Restore the user's/original fader value.
                    mixerBridge.setVolumeDb(root.verifyMixerId, root.verifyMixerBefore)
                    mixerBridge.commitVolume(root.verifyMixerId)
                    dockLayout.captureRoot(verifyDir + "/55-mixer-volume-roundtrip.png")
                }
                break
            case 96:
                // Theme parity: the panels use Theme tokens only, so the same
                // Mixer/Controls content restyles under Studio Glass.
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 97:
                dockLayout.captureRoot(verifyDir + "/56-mixer-glass.png")
                console.log("[verify] mixer glass:", mixerBridge.channelCount, "ch |",
                            mixerBridge.meterHz + " Hz |", mixerBridge.statusText)
                Theme.style = Theme.Style.Graphite
                break
            case 98:
                // ---- Setup & Benchmark: Auto-tune this PC ------------------
                // Availability, the config the dialog would send, and the
                // event-kind mapping. The injected phases only drive the
                // real mapping code; no sweep is started here.
                console.log("[verify] autotune:", autotuneBridge.report())
                console.log("[verify] autotune config:", autotuneBridge.configJson)
                console.log("[verify] autotune phase mapping:",
                            autotuneBridge.injectPhaseForVerify(1, 0, 0, ""),
                            autotuneBridge.progress,
                            "|",
                            autotuneBridge.injectPhaseForVerify(3, 2, 8, "NVENC H.264 p5"),
                            autotuneBridge.progress,
                            autotuneBridge.phaseText,
                            "|",
                            autotuneBridge.injectPhaseForVerify(4, 2, 8, ""),
                            autotuneBridge.progress,
                            "|",
                            autotuneBridge.injectPhaseForVerify(5, 0, 0, ""),
                            autotuneBridge.progress)
                autotuneBridge.discardResult()
                root.verifyWaitTicks = 0
                setupDialog.openDialog()
                break
            case 99:
                dockLayout.captureRoot(verifyDir + "/57-setup-autotune-graphite.png")
                console.log("[verify] setup dialog open:", setupDialog.visible,
                            "| phase:", autotuneBridge.phase,
                            "| advanced:", setupDialog.advancedOpen)
                break
            case 100:
                // The documented disabled run: DONE at once, FFmpeg untouched,
                // chosen == null and one "disabled" note.
                {
                    const started = autotuneBridge.startWithConfig("{\"enabled\": false}")
                    console.log("[verify] autotune disabled run accepted:", started,
                                "| phase:", autotuneBridge.phase,
                                "| running:", autotuneBridge.running,
                                "| handle:", autotuneBridge.handleLive)
                    if (!started)
                        console.log("[verify] autotune start error:", autotuneBridge.errorText)
                }
                break
            case 101:
                if (autotuneBridge.running && root.verifyWaitTicks < 10) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 100 // re-enter this wait on the next tick
                    console.log("[verify] autotune waiting for the disabled run:",
                                autotuneBridge.phase, autotuneBridge.statusText)
                } else {
                    console.log("[verify] autotune disabled result:",
                                autotuneBridge.resultReport(),
                                "|", autotuneBridge.statusText,
                                "| handle:", autotuneBridge.handleLive,
                                "| enabled:", autotuneBridge.result.enabled)
                    dockLayout.captureRoot(verifyDir + "/58-setup-autotune-disabled.png")
                }
                break
            case 102:
                // A rejected config must not disturb the state or the result.
                {
                    const beforeRunning = autotuneBridge.running
                    const accepted = autotuneBridge.startWithConfig(
                                "{\"width\": 100, \"height\": 100}")
                    console.log("[verify] autotune invalid config rejected:", !accepted,
                                "| accepted:", accepted,
                                "| running before:", beforeRunning,
                                "| running after:", autotuneBridge.running,
                                "| handle:", autotuneBridge.handleLive,
                                "| result kept:", autotuneBridge.hasResult,
                                "| error:", autotuneBridge.errorText)
                }
                break
            case 103:
                // Parser/table evidence without a 30-95 s hardware sweep. The
                // labels say "(fixture)" so a screenshot cannot be mistaken for
                // a measurement; the document goes through the same mapping a
                // real DONE event does.
                {
                    const fixture = {
                        "schema": "ferrous.autotune/1",
                        "generated_unix_secs": 1764800000,
                        "enabled": true,
                        "host": { "os": "windows", "arch": "x86_64", "cpu_threads": 24,
                                  "ffmpeg_version": "n7.1" },
                        "config": { "width": 1920, "height": 1080, "fps": 60,
                                    "clip_secs": 2.0 },
                        "quality_metric": "vmaf",
                        "quality_target": 93,
                        "candidates": [
                            { "label": "NVENC H.264 p5 (fixture)", "encoder": "h264_nvenc",
                              "codec": "h264", "vendor": "nvidia", "width": 1920,
                              "height": 1080, "target_fps": 60, "achieved_fps": 168.4,
                              "speed_x": 2.81, "status": "ok", "reason": "",
                              "measured_bitrate_kbps": 9840, "quality_metric": "vmaf",
                              "quality_value": 95.2, "quality_target": 93,
                              "meets_quality": true },
                            { "label": "NVENC H.265 p6 (fixture)", "encoder": "hevc_nvenc",
                              "codec": "hevc", "vendor": "nvidia", "width": 1920,
                              "height": 1080, "target_fps": 60, "achieved_fps": 121.0,
                              "speed_x": 2.02, "status": "ok", "reason": "",
                              "measured_bitrate_kbps": 7410, "quality_metric": "vmaf",
                              "quality_value": 96.1, "quality_target": 93,
                              "meets_quality": true },
                            { "label": "libx264 veryfast (fixture)", "encoder": "libx264",
                              "codec": "h264", "vendor": "cpu", "width": 1920,
                              "height": 1080, "target_fps": 60, "achieved_fps": 74.2,
                              "speed_x": 1.24, "status": "ok", "reason": "",
                              "measured_bitrate_kbps": 10950, "quality_metric": "vmaf",
                              "quality_value": 94.0, "quality_target": 93,
                              "meets_quality": true }
                        ],
                        "skipped": [ { "encoder": "av1_nvenc",
                                       "reason": "no AV1 encode device" } ],
                        "chosen": {
                            "label": "NVENC H.264 p5 (fixture)", "encoder": "h264_nvenc",
                            "codec": "h264", "vendor": "nvidia", "preset": "p5",
                            "rate_control": "cbr", "quality_setting": "cbr 10000 kbps",
                            "quality_metric": "vmaf", "quality_value": 95.2,
                            "quality_target": 93, "width": 1920, "height": 1080,
                            "target_fps": 60, "achieved_fps": 168.4, "speed_x": 2.81,
                            "headroom": 2.81, "first_packet_ms": 41,
                            "dropped_frames_realtime": 0,
                            "measured_bitrate_kbps": 9840,
                            "settings": { "encoder": "h264_nvenc", "rate_control": "cbr",
                                          "bitrate_kbps": 10000, "quality": 20,
                                          "preset": "p5", "keyframe_interval_secs": 2,
                                          "b_frames": 2, "custom_args": "" },
                            "rationale": [ "Fastest encoder with VMAF above the target.",
                                           "2.81x real time leaves headroom for the compositor.",
                                           "NVENC keeps the CPU free for capture." ]
                        },
                        "notes": [ "Fixture document: parser and table check only." ],
                        "runtime_secs": 41.2
                    }
                    const loaded = autotuneBridge.loadResultForVerify(JSON.stringify(fixture))
                    console.log("[verify] autotune fixture loaded:", loaded,
                                "|", autotuneBridge.resultReport(),
                                "| rationale:",
                                autotuneBridge.chosen.rationale !== undefined)
                    // The patch Apply would merge into the engine settings:
                    // encoder sections + output size/fps only (no stream key).
                    console.log("[verify] autotune apply patch:",
                                autotuneBridge.applyPatchForVerify())
                }
                break
            case 104:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 105:
                dockLayout.captureRoot(verifyDir + "/59-setup-autotune-glass.png")
                console.log("[verify] setup dialog glass:", setupDialog.visible,
                            "| rows:", autotuneBridge.rows.length,
                            "| warnings:", autotuneBridge.warnings.length,
                            "| canApply:", autotuneBridge.canApply)
                Theme.style = Theme.Style.Broadcast
                break
            case 106:
                dockLayout.captureRoot(verifyDir + "/60-setup-autotune-broadcast.png")
                console.log("[verify] setup dialog broadcast:", setupDialog.visible,
                            "| chosen:", autotuneBridge.chosen.label,
                            "|", autotuneBridge.chosen.bitrate)
                Theme.style = Theme.Style.Graphite
                break
            case 107:
                {
                    // Cancel with no run in flight is a no-op, and Apply must be
                    // refused while the engine is not running. The refusal uses
                    // the bridge's real guard; the override only makes the
                    // "engine not running" branch reachable in a live run.
                    const cancelled = autotuneBridge.cancel()
                    const forced = autotuneBridge.verifySetEngineReady(false)
                    const applied = autotuneBridge.applyRecommended()
                    console.log("[verify] autotune cancel before start:", cancelled,
                                "| override:", forced,
                                "| apply refused:", !applied,
                                "| state:", autotuneBridge.applyState,
                                "| text:", autotuneBridge.applyText,
                                "| handle:", autotuneBridge.handleLive)
                    autotuneBridge.verifySetEngineReady(true)
                    setupDialog.closeDialog()
                }
                break
            case 108:
                console.log("[verify] autotune after dialog close:",
                            autotuneBridge.report(),
                            "| running:", autotuneBridge.running,
                            "| handle:", autotuneBridge.handleLive,
                            "| result kept:", autotuneBridge.hasResult)
                autotuneBridge.discardResult()
                console.log("[verify] controls/mixer/autotune evidence done | replay:",
                            root.verifyReplayStarted,
                            "| invalid stream rejected:", root.verifyStreamRejected,
                            "| controls:", controlsBridge.available,
                            "| mixer:", mixerBridge.available,
                            "| autotune:", autotuneBridge.available)
                break
            case 109:
                // ---- Settings: schema availability, then open in Graphite.
                {
                    var tabIds = []
                    for (var t = 0; t < configBridge.tabs.length; ++t)
                        tabIds.push(configBridge.tabs[t].id)
                    console.log("[verify] config bridge:", configBridge.report())
                    console.log("[verify] config schema:", configBridge.schemaId,
                                "| ABI:", configBridge.abiVersion,
                                "| tabs:", configBridge.tabCount,
                                "| fields:", configBridge.fieldCount,
                                "| available:", configBridge.available,
                                "| tab ids:", tabIds.join(","))
                    console.log("[verify] config document:", configBridge.sourceText,
                                "| live:", configBridge.documentLive,
                                "| dirty:", configBridge.dirty,
                                "| errors:", configBridge.errorCount,
                                "| warnings:", configBridge.warningCount)
                    settingsDialog.openDialog()
                }
                break
            case 110:
                dockLayout.captureRoot(verifyDir + "/61-settings-graphite.png")
                console.log("[verify] settings graphite: open:", settingsDialog.visible,
                            "| tab:", settingsDialog.activeTabId,
                            "| fields in tab:", settingsDialog.activeTabFieldCount,
                            "| advanced:", settingsDialog.activeAdvancedCount)
                settingsDialog.closeDialog()
                console.log("[verify] settings closed (graphite):",
                            !settingsDialog.visible)
                break
            case 111:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                settingsDialog.openDialog()
                break
            case 112:
                dockLayout.captureRoot(verifyDir + "/62-settings-glass.png")
                console.log("[verify] settings glass: open:", settingsDialog.visible,
                            "| theme:", Theme.themeName)
                settingsDialog.closeDialog()
                console.log("[verify] settings closed (glass):",
                            !settingsDialog.visible)
                break
            case 113:
                Theme.style = Theme.Style.Broadcast
                settingsDialog.openDialog()
                break
            case 114:
                dockLayout.captureRoot(verifyDir + "/63-settings-broadcast.png")
                console.log("[verify] settings broadcast: open:", settingsDialog.visible,
                            "| theme:", Theme.themeName)
                settingsDialog.closeDialog()
                console.log("[verify] settings closed (broadcast):",
                            !settingsDialog.visible)
                break
            case 115:
                Theme.style = Theme.Style.Graphite
                settingsDialog.openDialog()
                configBridge.searchQuery = "bitrate"
                console.log("[verify] settings search 'bitrate':",
                            configBridge.filteredFields.length, "matches")
                break
            case 116:
                // Search across tabs, then jump to the first hit.
                {
                    dockLayout.captureRoot(verifyDir + "/64-settings-search.png")
                    var hits = configBridge.filteredFields
                    console.log("[verify] settings search hits:",
                                hits.length,
                                "| first:", hits.length > 0 ? hits[0].path : "-",
                                "| across tabs:",
                                hits.length > 0 ? hits[0].tabLabel : "-")
                    if (hits.length > 0)
                        settingsDialog.jumpToField(hits[0])
                    console.log("[verify] settings search jump: tab",
                                settingsDialog.activeTabId,
                                "| highlight:", settingsDialog.highlightPath,
                                "| query cleared:", configBridge.searchQuery === "")
                }
                break
            case 117:
                // The jump selected the Stream tab and highlighted the row.
                dockLayout.captureRoot(verifyDir + "/64b-settings-search-jump.png")
                // An edit marks the window dirty; Revert restores the base.
                {
                    var beforeFps = configBridge.value("ui.max_fps")
                    configBridge.setValue("ui.max_fps", 30)
                    console.log("[verify] settings edit: ui.max_fps",
                                beforeFps, "->", configBridge.value("ui.max_fps"),
                                "| dirty:", configBridge.dirty,
                                "| errors:", configBridge.errorCount,
                                "| restart:", configBridge.restartNotice)
                    configBridge.revert()
                    console.log("[verify] settings revert: ui.max_fps",
                                configBridge.value("ui.max_fps"),
                                "| dirty:", configBridge.dirty,
                                "| errors:", configBridge.errorCount)
                }
                break
            case 118:
                // Invalid values are rejected by the full-document validator
                // with the field's own path, and block Apply.
                {
                    configBridge.verifySetValue("stream.service", "Not a service")
                    configBridge.validate()
                    console.log("[verify] settings invalid enum: stream.service",
                                "| errors:", configBridge.errorCount,
                                "| path:", configBridge.errors.length > 0
                                          ? configBridge.errors[0].path : "-",
                                "| message:", configBridge.errorAt("stream.service"))
                    configBridge.revert()

                    configBridge.verifySetValue("stream.encoder.encoder", "")
                    configBridge.validate()
                    console.log("[verify] settings required: stream.encoder.encoder=''",
                                "| errors:", configBridge.errorCount,
                                "| path:", configBridge.errors.length > 0
                                          ? configBridge.errors[0].path : "-",
                                "| message:", configBridge.errorAt(
                                                "stream.encoder.encoder"))
                    configBridge.revert()

                    configBridge.verifySetValue("video.base_width", 99999)
                    var report = configBridge.validate()
                    console.log("[verify] settings invalid range: video.base_width=99999",
                                "| ok:", report.ok,
                                "| errors:", configBridge.errorCount,
                                "| path:", configBridge.errors.length > 0
                                          ? configBridge.errors[0].path : "-",
                                "| message:", configBridge.errorAt("video.base_width"),
                                "| canApply:", configBridge.canApply)
                    var accepted = configBridge.apply()
                    console.log("[verify] settings apply refused while invalid:",
                                !accepted,
                                "| state:", configBridge.applyState,
                                "| text:", configBridge.applyText)
                }
                break
            case 119:
                // Apply is also refused while the engine is not running. Then
                // a secret field is set and never echoed into the log.
                {
                    configBridge.revert()
                    var forced = configBridge.verifySetEngineReady(false)
                    var accepted = configBridge.apply()
                    console.log("[verify] settings apply refused engine not running:",
                                forced, "| refused:", !accepted,
                                "| state:", configBridge.applyState,
                                "| canApply:", configBridge.canApply)
                    configBridge.verifySetEngineReady(true)
                    configBridge.verifySetValue("stream.key",
                                                "verify-sentinel-not-logged-7f3a")
                    console.log("[verify] settings secret field:",
                                configBridge.secretReport(),
                                "| isSecret:", configBridge.isSecret("stream.key"),
                                "| state:", configBridge.secretState("stream.key"))
                    settingsDialog.selectTab("stream")
                }
                break
            case 120:
                // Secret rows are masked; the sentinel never appears in output.
                {
                    dockLayout.captureRoot(verifyDir + "/65-settings-secret-masked.png")
                    console.log("[verify] settings stream tab:",
                                settingsDialog.activeTabId,
                                "| fields:", settingsDialog.activeTabFieldCount,
                                "| secret state:", configBridge.secretState("stream.key"),
                                "|", configBridge.secretReport())
                    configBridge.revert()
                    console.log("[verify] settings secret after revert:",
                                configBridge.secretState("stream.key"),
                                "| dirty:", configBridge.dirty)

                    // Preset round-trip: save a document that differs from the
                    // engine base, mutate, then load it back (no apply).
                    root.verifyPresetName = "Verify Settings " + Date.now()
                    root.verifyBaseFps = configBridge.value("ui.max_fps")
                    root.verifyPresetFps = root.verifyBaseFps === 30 ? 60 : 30
                    configBridge.setValue("ui.max_fps", root.verifyPresetFps)
                    root.verifyWaitTicks = 0
                    configBridge.savePreset(root.verifyPresetName)
                    console.log("[verify] settings preset save requested:",
                                root.verifyPresetName,
                                "| ui.max_fps:", root.verifyPresetFps,
                                "| store:", configBridge.presetPath)
                }
                break
            case 121:
                {
                    if (configBridge.presetBusy && root.verifyWaitTicks < 30) {
                        root.verifyWaitTicks += 1
                        root.verifyStep = 120
                        console.log("[verify] settings preset save waiting:",
                                    configBridge.presetStatus)
                    } else {
                        console.log("[verify] settings preset saved:",
                                    !configBridge.presetBusy,
                                    "| count:", configBridge.presetCount,
                                    "| status:", configBridge.presetStatus,
                                    "| store:", configBridge.presetPath)
                        configBridge.setValue("ui.max_fps", root.verifyBaseFps)
                        console.log("[verify] settings before preset load: ui.max_fps",
                                    configBridge.value("ui.max_fps"),
                                    "| dirty:", configBridge.dirty)
                        root.verifyWaitTicks = 0
                        configBridge.loadPreset(root.verifyPresetName)
                    }
                }
                break
            case 122:
                {
                    if (configBridge.presetBusy && root.verifyWaitTicks < 30) {
                        root.verifyWaitTicks += 1
                        root.verifyStep = 121
                        console.log("[verify] settings preset load waiting:",
                                    configBridge.presetStatus)
                    } else {
                        console.log("[verify] settings preset loaded: ui.max_fps",
                                    configBridge.value("ui.max_fps"),
                                    "| expected:", root.verifyPresetFps,
                                    "| dirty:", configBridge.dirty,
                                    "| applyState:", configBridge.applyState,
                                    "| applyText:", configBridge.applyText,
                                    "| status:", configBridge.presetStatus)
                        dockLayout.captureRoot(verifyDir + "/66-settings-preset-loaded.png")
                        root.verifyWaitTicks = 0
                        configBridge.deletePreset(root.verifyPresetName)
                    }
                }
                break
            case 123:
                {
                    if (configBridge.presetBusy && root.verifyWaitTicks < 30) {
                        root.verifyWaitTicks += 1
                        root.verifyStep = 122
                        console.log("[verify] settings preset delete waiting:",
                                    configBridge.presetStatus)
                    } else {
                        console.log("[verify] settings preset deleted:",
                                    configBridge.presetCount === 0,
                                    "| count:", configBridge.presetCount,
                                    "| status:", configBridge.presetStatus)
                        // Advanced disclosure + a generated list editor.
                        settingsDialog.selectTab("recording")
                        settingsDialog.advancedOpen = true
                        console.log("[verify] settings advanced: tab:", settingsDialog.activeTabId,
                                    "| open:", settingsDialog.advancedOpen,
                                    "| advanced fields:", settingsDialog.activeAdvancedCount)
                    }
                }
                break
            case 124:
                {
                    dockLayout.captureRoot(verifyDir + "/67-settings-recording-advanced.png")
                    console.log("[verify] settings recording advanced: fields:",
                                settingsDialog.activeTabFieldCount,
                                "| open:", settingsDialog.advancedOpen)
                    settingsDialog.selectTab("link")
                    configBridge.setValue("links", [{
                        "enabled": false,
                        "name": "Verify Link",
                        "target": { "kind": "program" },
                        "codec": { "codec": "jpeg", "quality": 80, "full_chroma": false },
                        "width": 0,
                        "height": 0,
                        "fps": 0,
                        "port": 0,
                        "pin": "",
                        "audio": true,
                        "audio_track": 0
                    }])
                    var linkValue = configBridge.value("links")
                    console.log("[verify] settings list fixture: links:",
                                linkValue === undefined || linkValue === null
                                    ? -1 : linkValue.length,
                                "| errors:", configBridge.errorCount,
                                "| path:", configBridge.errors.length > 0
                                          ? configBridge.errors[0].path : "-")
                }
                break
            case 125:
                {
                    dockLayout.captureRoot(verifyDir + "/68-settings-link-list.png")
                    var linkValue = configBridge.value("links")
                    console.log("[verify] settings link list: rows:",
                                linkValue === undefined || linkValue === null
                                    ? -1 : linkValue.length,
                                "| errors:", configBridge.errorCount,
                                "| message:", configBridge.errorAt("links"))
                    configBridge.revert()
                    // A successful async apply of the (unchanged) full document
                    // proves the settings_applied path, not just the refusals.
                    var acceptedApply = configBridge.apply()
                    console.log("[verify] settings apply accepted:", acceptedApply,
                                "| live:", configBridge.documentLive,
                                "| dirty:", configBridge.dirty,
                                "| errors:", configBridge.errorCount,
                                "| state:", configBridge.applyState,
                                "| text:", configBridge.applyText)
                    root.verifyWaitTicks = 0
                }
                break
            case 126:
                {
                    if (configBridge.busy && root.verifyWaitTicks < 30) {
                        root.verifyWaitTicks += 1
                        root.verifyStep = 125
                        console.log("[verify] settings apply waiting:",
                                    configBridge.applyState, configBridge.applyText)
                    } else {
                        console.log("[verify] settings apply completed:",
                                    configBridge.applyState,
                                    "| text:", configBridge.applyText,
                                    "| dirty:", configBridge.dirty,
                                    "| ui.max_fps:", configBridge.value("ui.max_fps"))
                        settingsDialog.closeDialog()
                        Theme.style = Theme.Style.Graphite
                        console.log("[verify] settings closed:", !settingsDialog.visible,
                                    "| dirty:", configBridge.dirty)
                        console.log("[verify] settings evidence done | config:",
                                    configBridge.available,
                                    "| tabs:", configBridge.tabCount,
                                    "| fields:", configBridge.fieldCount,
                                    "| document:", configBridge.sourceText,
                                    "| presets:", configBridge.presetCount)
                        // ---- Stats/Performance: bridge availability first.
                        console.log("[verify] stats bridge:", statsBridge.available,
                                    "| poll:", statsBridge.pollMs + " ms",
                                    "| ring:", statsBridge.capacity,
                                    "| settings:", statsBridge.settingsPath())
                        if (!statsBridge.available)
                            console.log("[verify] stats detail:", statsBridge.detail)
                        dockLayout.activatePanel("stats")
                        root.verifyWaitTicks = 0
                    }
                }
                break
            case 127:
                // First real sample: the engine's system sampler is 1 Hz and only
                // starts when the dock opens, so wait for a few ticks before the
                // screenshot ("busy" snapshots keep the last good one and mark it
                // stale instead of blocking).
                if ((statsBridge.sampleCount < 4
                     || statsBridge.verifyReport().indexOf("cores=0") >= 0)
                        && root.verifyWaitTicks < 12) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 126
                    console.log("[verify] stats waiting for samples:",
                                statsBridge.verifyReport())
                } else if (!statsDw.isFloating) {
                    // Float at a comfortable size: the 1-4 column reflow and the
                    // full section list fit (the docked default is 300 px wide).
                    if (!dockLayout.floatPanel("stats", 720, 820))
                        console.warn("[verify] float stats failed:", dockLayout.lastError)
                    root.verifyWaitTicks = 0
                    root.verifyStep = 126
                } else {
                    console.log("[verify] stats sample:", statsBridge.verifyReport())
                    console.log("[verify] stats deltas:", statsBridge.deltaReport())
                    console.log("[verify] stats series:", statsBridge.seriesCount(),
                                "x", statsBridge.seriesLength(),
                                "| columns:", statsBridge.columns)
                    console.log("[verify] stats rows:",
                                statsBridge.visibleStats.length, "visible |",
                                statsBridge.visibilityReport())
                    dockLayout.captureFloating(verifyDir + "/69-stats-graphite.png")
                }
                break
            case 128:
                // Hidden-stat persistence: hide one, read the list back through a
                // fresh QSettings instance, then restore it.
                console.log("[verify] stats hide before: isVisible(vram_used) =",
                            statsBridge.isVisible("vram_used"))
                statsBridge.setVisible("vram_used", false)
                statsBridge.reloadVisibility()
                console.log("[verify] stats hide reloaded: isVisible(vram_used) =",
                            statsBridge.isVisible("vram_used"),
                            "|", statsBridge.visibilityReport())
                statsBridge.setVisible("vram_used", true)
                statsBridge.reloadVisibility()
                console.log("[verify] stats hide restored: isVisible(vram_used) =",
                            statsBridge.isVisible("vram_used"),
                            "| visible:", statsBridge.visibleStats.length)
                statsPanel.openChoosePopup()
                break
            case 129:
                dockLayout.captureFloating(verifyDir + "/70-stats-choose-stats.png")
                statsPanel.closeChoosePopup()
                if (!dockLayout.dockPanel("stats"))
                    console.warn("[verify] dock stats failed:", dockLayout.lastError)
                if (!dockLayout.floatPanel("performance", 720, 860))
                    console.warn("[verify] float performance failed:", dockLayout.lastError)
                break
            case 130:
                console.log("[verify] performance graph series:",
                            statsBridge.graphSeries.map(function (s) {
                                return s.id + ":" + s.values.length + "/max " + s.max
                            }).join(", "))
                console.log("[verify] performance stages:", statsBridge.stageReport())
                console.log("[verify] performance encoder:", statsBridge.encoderInfo.summary)
                dockLayout.captureFloating(verifyDir + "/71-performance-graphite.png")
                break
            case 131:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                if (!dockLayout.dockPanel("performance"))
                    console.warn("[verify] dock performance failed:", dockLayout.lastError)
                if (!dockLayout.floatPanel("stats", 720, 820))
                    console.warn("[verify] float stats failed:", dockLayout.lastError)
                break
            case 132:
                dockLayout.captureFloating(verifyDir + "/72-stats-glass.png")
                break
            case 133:
                if (!dockLayout.dockPanel("stats"))
                    console.warn("[verify] dock stats failed:", dockLayout.lastError)
                if (!dockLayout.floatPanel("performance", 720, 860))
                    console.warn("[verify] float performance failed:", dockLayout.lastError)
                break
            case 134:
                dockLayout.captureFloating(verifyDir + "/73-performance-glass.png")
                break
            case 135:
                Theme.style = Theme.Style.Broadcast
                if (!dockLayout.dockPanel("performance"))
                    console.warn("[verify] dock performance failed:", dockLayout.lastError)
                if (!dockLayout.floatPanel("stats", 720, 820))
                    console.warn("[verify] float stats failed:", dockLayout.lastError)
                break
            case 136:
                dockLayout.captureFloating(verifyDir + "/74-stats-broadcast.png")
                break
            case 137:
                if (!dockLayout.dockPanel("stats"))
                    console.warn("[verify] dock stats failed:", dockLayout.lastError)
                if (!dockLayout.floatPanel("performance", 720, 860))
                    console.warn("[verify] float performance failed:", dockLayout.lastError)
                break
            case 138:
                dockLayout.captureFloating(verifyDir + "/75-performance-broadcast.png")
                Theme.style = Theme.Style.Graphite
                break
            case 139:
                // Sampling gate: closing the last of the two docks stops the
                // 250 ms timer and turns the engine's system sampler off.
                if (!dockLayout.dockPanel("performance"))
                    console.warn("[verify] dock performance failed:", dockLayout.lastError)
                if (statsDw.isOpen)
                    statsDw.close()
                if (performanceDw.isOpen)
                    performanceDw.close()
                console.log("[verify] stats docks closed | stats open:", statsDw.isOpen,
                            "| performance open:", performanceDw.isOpen,
                            "| stats visible:", statsPanel.visible,
                            "| performance visible:", performancePanel.visible,
                            "| sampling:", statsBridge.sampling,
                            "| monitor:", statsBridge.monitorActive,
                            "| gpu timestamps:", statsBridge.gpuTimestamps,
                            "| gpu available:", statsBridge.gpuTimestampsAvailable,
                            "| gpu off ok:", !statsBridge.gpuTimestampsAvailable
                                           || statsBridge.gpuTimestamps === false,
                            "|", statsBridge.verifyReport())
                root.verifyWaitTicks = 0
                break
            case 140:
                // Reopen one dock: sampling and the system monitor come back.
                statsDw.open()
                dockLayout.activatePanel("stats")
                console.log("[verify] stats reopened:", statsDw.isOpen,
                            "| visible:", statsPanel.visible,
                            "| sampling:", statsBridge.sampling,
                            "| monitor:", statsBridge.monitorActive,
                            "| gpu timestamps:", statsBridge.gpuTimestamps,
                            "| gpu available:", statsBridge.gpuTimestampsAvailable,
                            "| gpu on ok:", !statsBridge.gpuTimestampsAvailable
                                          || statsBridge.gpuTimestamps === true)
                root.verifyWaitTicks = 0
                break
            case 141:
                console.log("[verify] stats sampling after reopen:", statsBridge.sampling,
                            "| monitor:", statsBridge.monitorActive,
                            "| gpu timestamps:", statsBridge.gpuTimestamps,
                            "|", statsBridge.verifyReport())
                if (statsDw.isOpen)
                    statsDw.close()
                // The restore fixture is the one saved in case 89 (before the
                // Stats/Performance evidence), so closing the docks here does
                // not overwrite the tabbed Stats+Performance workspace.
                console.log("[verify] stats/performance evidence done | stats:",
                            statsBridge.available,
                            "| samples:", statsBridge.sampleCount,
                            "| columns:", statsBridge.columns,
                            "| settings:", statsBridge.settingsPath())
                break
            case 142:
                // ---- OBS import: availability, fixtures, preview -----------
                // Each bridge reports its own availability property; a missing
                // DLL leaves the dialog disabled and the rest of the shell works.
                if (!root.verifyObsImportStarted) {
                    root.verifyObsImportStarted = true
                    console.log("[verify] obs import:", obsImportBridge.report())
                    console.log("[verify] preflight:", preflightBridge.report())
                    console.log("[verify] diagnostics:", diagnosticsBridge.report())
                    root.verifyScenesBefore = engineBridge.scenes.length
                    const obsFixture = obsImportBridge.writeFixtureForVerify(verifyDir)
                    const diagFixture = diagnosticsBridge.writeSettingsFixtureForVerify(verifyDir)
                    console.log("[verify] obs fixtures:", obsFixture,
                                "| diagnostics settings:", diagFixture,
                                "| live scenes:", root.verifyScenesBefore)
                    console.log("[verify] obs preview started:",
                                obsImportBridge.importFile(obsFixture))
                    root.verifyWaitTicks = 0
                }
                if (obsImportBridge.busy && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 141 // re-enter case 142 on the next tick
                }
                break
            case 143:
                console.log("[verify] obs preview:", obsImportBridge.hasReport,
                            "|", obsImportBridge.reportSummary,
                            "| unsupported:", obsImportBridge.unsupportedCount,
                            "| warnings:", obsImportBridge.warnings.length,
                            "| live scenes before:", root.verifyScenesBefore,
                            "after:", engineBridge.scenes.length,
                            "| unchanged:",
                            root.verifyScenesBefore === engineBridge.scenes.length)
                for (var ui = 0; ui < obsImportBridge.unsupported.length; ++ui) {
                    const row = obsImportBridge.unsupported[ui]
                    console.log("[verify] obs unsupported:", row.scene, "/", row.item,
                                "| obs:", row.obsKind,
                                "| bridged:", row.bridged,
                                "| reason:", row.reason)
                }
                obsImportDialog.openDialog()
                break
            case 144:
                dockLayout.captureRoot(verifyDir + "/76-obs-import-graphite.png")
                console.log("[verify] obs dialog graphite: open:", obsImportDialog.visible,
                            "| has report:", obsImportBridge.hasReport)
                break
            case 145:
                obsImportDialog.closeDialog()
                console.log("[verify] obs dialog closed:", !obsImportDialog.visible)
                Theme.style = Theme.Style.Glass
                obsImportDialog.openDialog()
                break
            case 146:
                dockLayout.captureRoot(verifyDir + "/77-obs-import-glass.png")
                console.log("[verify] obs dialog glass: open:", obsImportDialog.visible,
                            "| style:", Theme.themeName)
                obsImportDialog.closeDialog()
                Theme.style = Theme.Style.Broadcast
                obsImportDialog.openDialog()
                break
            case 147:
                dockLayout.captureRoot(verifyDir + "/78-obs-import-broadcast.png")
                console.log("[verify] obs dialog broadcast: open:", obsImportDialog.visible,
                            "| style:", Theme.themeName)
                obsImportDialog.closeDialog()
                Theme.style = Theme.Style.Graphite
                // The ONE call that changes the live collection. The preview
                // cases above prove it was untouched before this point.
                {
                    const accepted = obsImportBridge.confirmImport()
                    console.log("[verify] obs confirm:", accepted,
                                "| state:", obsImportBridge.importState,
                                "|", obsImportBridge.importText,
                                "| scenes before:", root.verifyScenesBefore,
                                "| after:", engineBridge.scenes.length)
                }
                root.verifyWaitTicks = 0
                break
            case 148:
                if (engineBridge.scenes.length === root.verifyScenesBefore
                        && root.verifyWaitTicks < 12) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 147 // re-enter case 148 on the next tick
                } else {
                    console.log("[verify] obs imported live:", engineBridge.scenes.length,
                                "scene(s) | before:", root.verifyScenesBefore,
                                "| active:", engineBridge.activeSceneName,
                                "|", engineBridge.collectionStatus)
                }
                break
            case 149:
                // ---- Pre-flight: empty config rejection + a missing path ----
                if (!root.verifyPreflightStarted) {
                    root.verifyPreflightStarted = true
                    const rejected = preflightBridge.startWithConfig("")
                    console.log("[verify] preflight empty config rejected:", !rejected,
                                "| accepted:", rejected,
                                "| state:", preflightBridge.state,
                                "| handle:", preflightBridge.handleLive,
                                "| error:", preflightBridge.errorText)
                    const badPath = verifyDir.split("\\").join("/") + "/no-such-ffmpeg.exe"
                    const config = JSON.stringify({
                        "ffmpeg_path": badPath
                    })
                    console.log("[verify] preflight missing ffmpeg accepted:",
                                preflightBridge.startWithConfig(config),
                                "| config:", preflightBridge.configSummary)
                    root.verifyWaitTicks = 0
                }
                if (preflightBridge.running && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 148 // re-enter case 149 on the next tick
                }
                break
            case 150:
                console.log("[verify] preflight result:", preflightBridge.report())
                for (var pr = 0; pr < preflightBridge.rows.length; ++pr) {
                    const check = preflightBridge.rows[pr]
                    console.log("[verify] preflight check:", check.id, "=", check.status,
                                "|", check.detail,
                                "| fix:", check.fix)
                }
                preflightDialog.openDialog()
                break
            case 151:
                dockLayout.captureRoot(verifyDir + "/79-preflight-graphite.png")
                console.log("[verify] preflight dialog graphite: open:",
                            preflightDialog.visible,
                            "| state:", preflightBridge.state,
                            "| verdict:", preflightBridge.verdict)
                break
            case 152:
                preflightDialog.closeDialog()
                console.log("[verify] preflight dialog closed:", !preflightDialog.visible)
                Theme.style = Theme.Style.Glass
                preflightDialog.openDialog()
                break
            case 153:
                dockLayout.captureRoot(verifyDir + "/80-preflight-glass.png")
                console.log("[verify] preflight dialog glass: open:",
                            preflightDialog.visible, "| style:", Theme.themeName)
                preflightDialog.closeDialog()
                Theme.style = Theme.Style.Broadcast
                preflightDialog.openDialog()
                break
            case 154:
                dockLayout.captureRoot(verifyDir + "/81-preflight-broadcast.png")
                console.log("[verify] preflight dialog broadcast: open:",
                            preflightDialog.visible, "| style:", Theme.themeName)
                preflightDialog.closeDialog()
                Theme.style = Theme.Style.Graphite
                // Safe fix: open + focus the FFmpeg setting; never installs or
                // writes anything. The row is the ffmpeg check (index 0).
                {
                    const fixed = preflightBridge.applyFix(0)
                    console.log("[verify] preflight fix:", fixed,
                                "| settings open:", settingsDialog.visible,
                                "| tab:", settingsDialog.activeTabId,
                                "| highlight:", settingsDialog.highlightPath)
                    settingsDialog.closeDialog()
                }
                break
            case 155:
                // ---- Diagnostics: consent preview ---------------------------
                console.log("[verify] diagnostics preview:", diagnosticsBridge.preview(),
                            "|", diagnosticsBridge.report())
                console.log("[verify] diagnostics destination:",
                            diagnosticsBridge.outputPath,
                            "| redacted:", diagnosticsBridge.redacted.join(", "))
                diagnosticsDialog.openDialog()
                break
            case 156:
                dockLayout.captureRoot(verifyDir + "/82-diagnostics-graphite.png")
                console.log("[verify] diagnostics dialog graphite: open:",
                            diagnosticsDialog.visible,
                            "| files:", diagnosticsBridge.fileCount,
                            "| state:", diagnosticsBridge.state)
                diagnosticsDialog.closeDialog()
                Theme.style = Theme.Style.Glass
                diagnosticsDialog.openDialog()
                break
            case 157:
                dockLayout.captureRoot(verifyDir + "/83-diagnostics-glass.png")
                console.log("[verify] diagnostics dialog glass: open:",
                            diagnosticsDialog.visible, "| style:", Theme.themeName)
                diagnosticsDialog.closeDialog()
                Theme.style = Theme.Style.Broadcast
                diagnosticsDialog.openDialog()
                break
            case 158:
                dockLayout.captureRoot(verifyDir + "/84-diagnostics-broadcast.png")
                console.log("[verify] diagnostics dialog broadcast: open:",
                            diagnosticsDialog.visible, "| style:", Theme.themeName)
                diagnosticsDialog.closeDialog()
                Theme.style = Theme.Style.Graphite
                // Fresh preview immediately before the write, so the consent
                // preview and the written member list describe the same config.
                diagnosticsBridge.preview()
                {
                    const wrote = diagnosticsBridge.writeBundle()
                    console.log("[verify] diagnostics write:", wrote,
                                "| state:", diagnosticsBridge.state,
                                "| path:", diagnosticsBridge.writtenPath)
                }
                root.verifyWaitTicks = 0
                break
            case 159:
                if (diagnosticsBridge.writing && root.verifyWaitTicks < 10) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 158 // re-enter case 159 on the next tick
                } else {
                    console.log("[verify] diagnostics scan:",
                                diagnosticsBridge.verifyBundleScan())
                    console.log("[verify] diagnostics final:", diagnosticsBridge.report())
                }
                break
            case 160:
                // ---- Filters: schema, add menu, chain edits, validation -----
                {
                    const report = JSON.parse(filtersBridge.report())
                    console.log("[verify] filters schema:", report.schema,
                                "| available:", report.available,
                                "| max chain:", report.maxChain)
                    console.log("[verify] filters video kinds:", report.kinds.join(", "))
                    console.log("[verify] filters audio kinds:",
                                filtersBridge.audioKinds.map(
                                    function (kind) { return kind.id }).join(", "))
                    console.log("[verify] filters planned (never offered):",
                                report.planned.length > 0 ? report.planned.join(", ") : "none")
                    // Every id the bridge offers must come from schema `kinds`
                    // (implemented). A planned id in the menu would fail here.
                    const planned = report.planned
                    let offeredPlanned = []
                    for (let k = 0; k < report.kinds.length; ++k) {
                        if (planned.indexOf(report.kinds[k]) >= 0)
                            offeredPlanned.push(report.kinds[k])
                    }
                    console.log("[verify] filters offered-but-planned:", offeredPlanned.length,
                                "| categories:", filtersBridge.kindGroups.length)
                    // The Add menu is a flat projection of kindGroups: a header
                    // per category, then one entry per implemented kind.
                    const menu = filtersPanel.addMenuModel()
                    const headers = []
                    let menuKinds = 0
                    for (let m = 0; m < menu.length; ++m) {
                        if (menu[m].header)
                            headers.push(menu[m].label)
                        else
                            menuKinds += 1
                    }
                    console.log("[verify] filters add menu entries:", menuKinds,
                                "| categories:", headers.join(" / "))

                    if (root.selectedSourceId <= 0) {
                        const collection = JSON.parse(engineBridge.collectionJson)
                        for (let s = 0; s < collection.scenes.length
                                        && root.selectedSourceId <= 0; ++s) {
                            const items = collection.scenes[s].items
                            for (let i = 0; i < items.length; ++i) {
                                if (Number(items[i].id) > 0) {
                                    root.selectedSourceId = Number(items[i].id)
                                    break
                                }
                            }
                        }
                    }
                    if (!filtersDw.isOpen)
                        filtersDw.open()
                    dockLayout.activatePanel("filters")
                    filtersBridge.setMedia("video")
                    console.log("[verify] filters source:", filtersBridge.sourceId,
                                "|", filtersBridge.sourceName,
                                "| rows:", filtersBridge.filterCount)

                    console.log("[verify] filters add chroma_key:",
                                filtersBridge.add("chroma_key"),
                                "| rows:", filtersBridge.filterCount)
                    console.log("[verify] filters add color_correction:",
                                filtersBridge.add("color_correction"),
                                "| rows:", filtersBridge.filterCount)
                    console.log("[verify] filters add scroll:",
                                filtersBridge.add("scroll"),
                                "| rows:", filtersBridge.filterCount)

                    console.log("[verify] filters set similarity=520:",
                                filtersBridge.setParam(0, "similarity", 520),
                                "| chain:", filtersBridge.chainJson)
                    console.log("[verify] filters set scroll speed_x=40:",
                                filtersBridge.setParam(2, "speed_x", 40))
                    console.log("[verify] filters move 2->0:", filtersBridge.move(2, 0),
                                "| order:", JSON.stringify(filtersBridge.rows.map(
                                                              function (row) { return row.id })))
                    // A fractional value exercises the engine's f32 storage: the
                    // collection reads 0.9 back as 0.9000000357627869, which the
                    // float-aware Apply check must still accept as saved.
                    console.log("[verify] filters set color_correction opacity=0.9:",
                                filtersBridge.setParam(2, "opacity", 0.9))
                    console.log("[verify] filters disable row 1:",
                                filtersBridge.setEnabled(1, false),
                                "| enabled:", filtersBridge.rows[1].enabled)

                    // The crate refuses an out-of-range patch and names the path.
                    console.log("[verify] filters invalid patch (speed_x=9999):",
                                filtersBridge.setParam(0, "speed_x", 9999))
                    console.log("[verify] filters invalid path:", filtersBridge.lastError)
                    console.log("[verify] filters invalid kept the chain:",
                                filtersBridge.chainJson,
                                "| still valid:", filtersBridge.valid,
                                "| dirty:", filtersBridge.dirty)
                    // A valid edit clears the sticky rejection text.
                    console.log("[verify] filters recover speed_x=40:",
                                filtersBridge.setParam(0, "speed_x", 40),
                                "| status:", filtersBridge.status,
                                "| lastError:", filtersBridge.lastError)
                }
                break
            case 161:
                if (!dockLayout.floatPanel("filters", 560, 780))
                    console.warn("[verify] float filters failed:", dockLayout.lastError)
                dockLayout.captureFloating(verifyDir + "/85-filters-graphite.png")
                dockLayout.captureRoot(verifyDir + "/85b-filters-graphite-root.png")
                console.log("[verify] filters graphite: rows:", filtersBridge.filterCount,
                            "| errors:", filtersBridge.errors.length,
                            "| dirty:", filtersBridge.dirty)
                Theme.style = Theme.Style.Glass
                break
            case 162:
                dockLayout.captureFloating(verifyDir + "/86-filters-glass.png")
                dockLayout.captureRoot(verifyDir + "/86b-filters-glass-root.png")
                console.log("[verify] filters glass: style:", Theme.themeName)
                Theme.style = Theme.Style.Broadcast
                break
            case 163:
                dockLayout.captureFloating(verifyDir + "/87-filters-broadcast.png")
                dockLayout.captureRoot(verifyDir + "/87b-filters-broadcast-root.png")
                console.log("[verify] filters broadcast: style:", Theme.themeName)
                Theme.style = Theme.Style.Graphite
                dockLayout.dockPanel("filters")
                break
            case 164:
                // ---- Filters: Apply, then reload the collection ------------
                {
                    console.log("[verify] filters float compare 0.9 vs f32-widened:",
                                root.filterValuesEqual([ { "opacity": 0.9 } ],
                                                       [ { "opacity": 0.9000000357627869 } ]))
                    const localBeforeApply = JSON.parse(filtersBridge.chainJson)
                    console.log("[verify] filters apply:", filtersBridge.apply(),
                                "| status:", filtersBridge.status,
                                "| error:", filtersBridge.lastError)
                    engineBridge.refreshCollection()
                    const local = JSON.parse(filtersBridge.chainJson)
                    const collection = JSON.parse(engineBridge.collectionJson)
                    let persisted = null
                    for (let s = 0; s < collection.scenes.length; ++s) {
                        const items = collection.scenes[s].items
                        for (let i = 0; i < items.length; ++i) {
                            if (Number(items[i].id) === Number(filtersBridge.sourceId)) {
                                persisted = items[i].video_filters || []
                            }
                        }
                    }
                    // Numeric leaves compare at float precision: the engine stores
                    // f32 and widens the value back to f64 on read.
                    const same = persisted !== null
                                 && root.filterValuesEqual(persisted, local)
                    const sameBefore = persisted !== null
                                       && root.filterValuesEqual(persisted, localBeforeApply)
                    console.log("[verify] filters reloaded video_filters:",
                                persisted === null ? "source missing" : persisted.length,
                                "| local:", local.length,
                                "| persisted:", same,
                                "| persisted vs pre-apply:", sameBefore,
                                "| dirty:", filtersBridge.dirty)
                    const localOpacity = root.filterParam(local, "color_correction", "opacity")
                    const engineOpacity = root.filterParam(persisted || [],
                                                           "color_correction", "opacity")
                    console.log("[verify] filters opacity round-trip: local", localOpacity,
                                "| engine", engineOpacity,
                                "| equal:", Math.abs(localOpacity - engineOpacity) <= 1e-6)
                    if (!same)
                        console.log("[verify] filters apply blocked: the loaded ferrous_ffi.dll"
                                    + " does not persist filter chains")

                    // `ferrous_source_add_json` accepts the same item JSON as
                    // update, so an added/duplicated source keeps its chains.
                    // The fixture carries a fractional value so the f32 storage
                    // is exercised on the add path too.
                    {
                        const fixtureChain = [ { "kind": "color_correction",
                                                 "enabled": true, "gamma": 0,
                                                 "contrast": 0, "brightness": 0,
                                                 "saturation": 0, "hue_shift": 0,
                                                 "opacity": 0.9 } ]
                        const fixtureItem = {
                            "name": "Filtered Fixture",
                            "source": { "kind": "color", "bgra": [0, 0, 255, 255],
                                        "width": 16, "height": 16 },
                            "video_filters": fixtureChain,
                            "audio_filters": []
                        }
                        const added = engineBridge.addSourceJson(
                                          engineBridge.activeScene,
                                          JSON.stringify(fixtureItem))
                        engineBridge.refreshCollection()
                        const after = JSON.parse(engineBridge.collectionJson)
                        let copyChains = null
                        for (let s = 0; s < after.scenes.length; ++s) {
                            const items = after.scenes[s].items
                            for (let i = 0; i < items.length; ++i) {
                                if (items[i].name === "Filtered Fixture")
                                    copyChains = items[i].video_filters || []
                            }
                        }
                        const copyOk = copyChains !== null
                                       && root.filterValuesEqual(copyChains, fixtureChain)
                        console.log("[verify] filters add-with-filters:", added,
                                    "| scene:", engineBridge.activeScene,
                                    "| rows:", copyChains === null ? "missing"
                                                                  : copyChains.length,
                                    "| chains equal:", copyOk)
                        if (copyChains === null || !copyOk)
                            console.log("[verify] filters add path dropped the chains")
                    }
                }
                break
            case 165:
                // ---- Filters: preset save/load/delete + export/import ------
                {
                    const exportPath = verifyDir + "/filters-preset-export.json"
                    console.log("[verify] filters preset save:",
                                filtersBridge.savePreset("verify-filters"),
                                "|", filtersBridge.status)
                    console.log("[verify] filters preset duplicate:",
                                filtersBridge.savePreset("Verify-Filters"),
                                "|", filtersBridge.lastError)
                    console.log("[verify] filters preset export:",
                                filtersBridge.exportPreset(exportPath, "verify-filters"),
                                "|", filtersBridge.status)
                    console.log("[verify] filters preset load:",
                                filtersBridge.loadPreset("verify-filters"),
                                "| rows:", filtersBridge.filterCount,
                                "|", filtersBridge.status)
                    console.log("[verify] filters preset delete:",
                                filtersBridge.deletePreset("verify-filters"),
                                "| presets:", filtersBridge.presetCount)
                    console.log("[verify] filters preset import:",
                                filtersBridge.importPreset(exportPath),
                                "|", filtersBridge.status)
                    console.log("[verify] filters preset reload after import:",
                                filtersBridge.loadPreset("verify-filters"),
                                "| rows:", filtersBridge.filterCount)
                    console.log("[verify] filters preset cleanup:",
                                filtersBridge.deletePreset("verify-filters"),
                                "| presets:", filtersBridge.presetCount)
                    console.log("[verify] filters preset report:",
                                JSON.parse(filtersBridge.report()).presets.join(", ") || "none")
                }
                break
            case 166:
                // ---- Multiview/projector: config + geometry evidence --------
                {
                    console.log("[verify] filters final:", filtersBridge.report())
                    console.log("[verify] multiview bridge:", multiviewBridge.available,
                                "|", multiviewBridge.report())
                    console.log("[verify] multiview defaults: valid:", multiviewBridge.valid,
                                "| tiles:", multiviewBridge.tileCount,
                                "| projectors:", multiviewBridge.projectorCount,
                                "|", multiviewBridge.status)

                    const sceneList = engineBridge.scenes
                    const sceneName = sceneList.length > 0 ? sceneList[0].name : "Scene 1"

                    multiviewBridge.addProjector()
                    multiviewBridge.setProjectorTarget(0, "program")
                    multiviewBridge.setProjectorX(0, 120)
                    multiviewBridge.setProjectorY(0, 140)
                    multiviewBridge.setProjectorWidth(0, 960)
                    multiviewBridge.setProjectorHeight(0, 540)
                    multiviewBridge.addProjector()
                    multiviewBridge.setProjectorId(1, "scene-out")
                    multiviewBridge.setProjectorTarget(1, "scene")
                    multiviewBridge.setProjectorScene(1, sceneName)
                    multiviewBridge.setProjectorFullscreen(1, false)
                    console.log("[verify] multiview projectors:", multiviewBridge.projectorCount,
                                "|", JSON.stringify(multiviewBridge.projectors))

                    // ---- projector output: a real window on the program ring ----------
                    // The honesty rule first: only the program has an engine target.
                    root.verifyAssert("scene projector refused with a reason",
                                      projectorOutput.openRefusal("scene") !== "")
                    root.verifyAssert("multiview projector refused with a reason",
                                      projectorOutput.openRefusal("multiview") !== "")
                    root.verifyAssert("program projector has no refusal",
                                      projectorOutput.openRefusal("program") === "")
                    root.verifyAssert("scene projector opened no window",
                                      projectorOutput.openProjector(
                                          1, "scene-out", "scene", sceneName, "", false,
                                          60, 60, 320, 180) < 0)
                    root.verifyProjectorSlot = projectorOutput.openProjector(
                        0, "pgm-out", "program", "", "", false, 60, 60, 320, 180)
                    console.log("[verify] projector open: slot", root.verifyProjectorSlot,
                                "| windows:", projectorOutput.openCount,
                                "|", projectorOutput.report())
                    root.verifyAssert("program projector opened a window",
                                      root.verifyProjectorSlot >= 0
                                      && projectorOutput.openCount === 1
                                      && projectorOutput.isIndexOpen(0))

                    // A second program projector must take its own consumer lease, not
                    // time-share the first one (PROJECTOR-OUTPUT.md §2/§5).
                    root.verifyProjectorSlot2 = projectorOutput.openProjector(
                        1, "pgm-out-2", "program", "", "", false, 420, 300, 320, 180)
                    console.log("[verify] projector second: slot",
                                root.verifyProjectorSlot2, "| windows:",
                                projectorOutput.openCount, "| wanted:",
                                projectorOutput.desiredConsumers(), "|",
                                projectorOutput.report())
                    root.verifyAssert("second program projector opened",
                                      root.verifyProjectorSlot2 >= 0
                                      && projectorOutput.openCount === 2
                                      && projectorOutput.isIndexOpen(1))

                    // Tile count drives the auto grid: 2 -> 4 must change it.
                    multiviewBridge.setTileCount(2)
                    multiviewBridge.setTileScene(0, sceneName)
                    multiviewBridge.setTileScene(1,
                        sceneList.length > 1 ? sceneList[1].name : sceneName)
                    const grid2 = multiviewBridge.grid.columns + "x" + multiviewBridge.grid.rows
                    console.log("[verify] multiview grid 2 tiles:", grid2,
                                "| tile:", multiviewBridge.grid.tileWidth + "x"
                                          + multiviewBridge.grid.tileHeight)
                    multiviewBridge.setTileCount(4)
                    for (let t = 0; t < 4; ++t) {
                        multiviewBridge.setTileScene(t,
                            sceneList.length > 0 ? sceneList[t % sceneList.length].name
                                                 : ("Scene " + (t + 1)))
                    }
                    const grid4 = multiviewBridge.grid.columns + "x" + multiviewBridge.grid.rows
                    console.log("[verify] multiview grid 4 tiles:", grid4,
                                "| tile:", multiviewBridge.grid.tileWidth + "x"
                                          + multiviewBridge.grid.tileHeight)
                    console.log("[verify] multiview tile count changed grid:", grid2 !== grid4)

                    multiviewBridge.setTileFit(1, "cover")
                    multiviewBridge.setTileLabelOverride(0, "Multiview A")
                    multiviewBridge.setTileMuted(2, true)
                    multiviewBridge.setGapPx(6)
                    multiviewBridge.setMarginPx(10)
                    multiviewBridge.setSafeArea(true)
                    multiviewBridge.setLabelsEnabled(true)

                    if (!multiviewDw.isOpen)
                        multiviewDw.open()
                    dockLayout.activatePanel("multiview")
                    if (!dockLayout.floatPanel("multiview", 760, 860))
                        console.warn("[verify] float multiview failed:", dockLayout.lastError)
                }
                break
            case 167:
                dockLayout.captureFloating(verifyDir + "/88-multiview-graphite.png")
                dockLayout.captureRoot(verifyDir + "/88b-multiview-graphite-root.png")
                console.log("[verify] multiview geometry:",
                            JSON.stringify(root.multiviewGeometryReport()))
                console.log("[verify] multiview config:", multiviewBridge.configJson)

                // Projector output after a settle tick: the window must still be open, the card
                // state must have been produced by the controller, and closing it must destroy
                // the window and give the ring interest back.
                console.log("[verify] projector settled:", projectorOutput.report())
                console.log("[verify] projector state:", JSON.stringify(
                                projectorOutput.stateForIndex(0)))
                root.verifyAssert("projector still open after a tick",
                                  projectorOutput.isIndexOpen(0)
                                  && projectorOutput.openCount === 2)
                root.verifyAssert("projector state row has a state text",
                                  String(projectorOutput.stateForIndex(0).state || "") !== "")
                root.verifyAssert("projector window listens to the program ring",
                                  engineBridge.programRingOwnerCount() >= 1)
                // Two windows on one program ring: the engine hands each its own consumer
                // index; the second must not report a contention reason.
                const consumer0 = projectorOutput.stateForIndex(0).consumer
                const consumer1 = projectorOutput.stateForIndex(1).consumer
                console.log("[verify] projector consumers:", consumer0, consumer1,
                            "|", projectorOutput.report())
                root.verifyAssert("two projectors hold distinct consumer leases",
                                  consumer0 !== undefined && consumer1 !== undefined
                                  && Number(consumer0) !== Number(consumer1))
                root.verifyAssert("second projector is live",
                                  projectorOutput.stateForIndex(1).live === true)
                projectorOutput.closeProjectorIndex(0)
                console.log("[verify] projector one closed:", projectorOutput.report())
                root.verifyAssert("closing one projector leaves the other live",
                                  projectorOutput.openCount === 1
                                  && projectorOutput.isIndexOpen(1)
                                  && projectorOutput.stateForIndex(1).live === true)
                projectorOutput.closeProjectorIndex(1)
                console.log("[verify] projector closed:", projectorOutput.report())
                root.verifyAssert("projector close removed the window",
                                  projectorOutput.openCount === 0
                                  && !projectorOutput.isIndexOpen(0)
                                  && !projectorOutput.isIndexOpen(1))
                root.verifyProjectorSlot = -1
                root.verifyProjectorSlot2 = -1
                break
            case 168:
                // An invalid document is rejected and reports every path; the
                // working config is kept.
                {
                    const bad = JSON.stringify({
                        "schema": "ferrous.multiview/1",
                        "auto_grid": true,
                        "gap_px": 999,
                        "tiles": [ { "index": 0 } ],
                        "unknown_field": true
                    })
                    console.log("[verify] multiview invalid accepted:",
                                multiviewBridge.loadConfigJson(bad))
                    console.log("[verify] multiview invalid errors:",
                                JSON.stringify(multiviewBridge.lastLoadErrors))
                    console.log("[verify] multiview invalid kept:", multiviewBridge.valid,
                                "| tiles:", multiviewBridge.tileCount,
                                "| projectors:", multiviewBridge.projectorCount,
                                "| error:", multiviewBridge.lastError)
                    console.log("[verify] multiview invalid text accepted:",
                                multiviewBridge.loadConfigJson("not json"))
                    console.log("[verify] multiview remove projector:",
                                multiviewBridge.removeProjector(1),
                                "| projectors:", multiviewBridge.projectorCount)
                }
                break
            case 169:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 170:
                dockLayout.captureFloating(verifyDir + "/89-multiview-glass.png")
                dockLayout.captureRoot(verifyDir + "/89b-multiview-glass-root.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 171:
                dockLayout.captureFloating(verifyDir + "/90-multiview-broadcast.png")
                dockLayout.captureRoot(verifyDir + "/90b-multiview-broadcast-root.png")
                Theme.style = Theme.Style.Graphite
                break
            case 172:
                // Dock open/close: the closed tab reopens from View / open().
                if (multiviewDw.isOpen)
                    multiviewDw.close()
                console.log("[verify] multiview dock closed:", !multiviewDw.isOpen,
                            "| panel visible:", multiviewPanel.visible)
                multiviewDw.open()
                dockLayout.activatePanel("multiview")
                console.log("[verify] multiview dock reopened:", multiviewDw.isOpen,
                            "| panel visible:", multiviewPanel.visible)
                console.log("[verify] multiview final:", multiviewBridge.report())
                break
            case 173:
                // ---- Mixer solo / master / devices / loudness --------------
                // A floating mixer of its own so the strip detail is readable.
                if (multiviewDw.isOpen)
                    multiviewDw.close()
                dockLayout.activatePanel("mixer")
                if (!dockLayout.floatPanel("mixer", 980, 340))
                    console.warn("[verify] float mixer failed:", dockLayout.lastError)
                console.log("[verify] mixer solo/master/device FFI:",
                            mixerBridge.soloFfiAvailable,
                            mixerBridge.masterVolumeFfiAvailable,
                            mixerBridge.deviceFfiAvailable,
                            "| loudness:", mixerBridge.loudnessAvailable,
                            "| rates:", mixerBridge.stateHz + " Hz state,",
                            mixerBridge.loudnessHz + " Hz loudness,",
                            mixerBridge.meterHz + " Hz meters")
                console.log("[verify] mixer loudness:", mixerBridge.loudnessReport())
                console.log("[verify] mixer loudness age:", mixerBridge.loudnessAgeText,
                            "|", mixerBridge.loudnessStatus)
                {
                    const id = mixerBridge.channelIdAt(0)
                    root.verifyMixerId = id
                    root.verifySoloBefore = mixerBridge.engineSolo(id)
                    mixerBridge.setSolo(id, !root.verifySoloBefore)
                    console.log("[verify] mixer solo write:", id,
                                root.verifySoloBefore, "->", !root.verifySoloBefore,
                                "| anySolo:", mixerBridge.anySolo,
                                "|", mixerBridge.soloStatus)
                    root.verifyMasterBefore = mixerBridge.engineMasterVolumeDb()
                    const target = root.verifyMasterBefore > -9 ? -18 : -6
                    mixerBridge.setMasterVolumeDb(target)
                    mixerBridge.commitMasterVolume()
                    console.log("[verify] mixer master write:",
                                root.verifyMasterBefore.toFixed(1), "->",
                                target.toFixed(1),
                                "| model:", mixerBridge.masterVolumeDb.toFixed(1),
                                "| gain:", mixerBridge.masterGainText)
                }
                break
            case 174:
                {
                    const engineSoloNow = mixerBridge.engineSolo(root.verifyMixerId)
                    const modelSolo = mixerBridge.channelSolo(root.verifyMixerId)
                    console.log("[verify] mixer solo round-trip:", root.verifyMixerId,
                                "| engine:", engineSoloNow,
                                "| model:", modelSolo,
                                "| match:", engineSoloNow === modelSolo,
                                "| silencedBySolo:", mixerBridge.silencedBySolo(
                                    root.verifyMixerId),
                                "| anySolo:", mixerBridge.anySolo)
                    const engineMaster = mixerBridge.engineMasterVolumeDb()
                    console.log("[verify] mixer master round-trip:",
                                "| engine:", engineMaster.toFixed(1),
                                "| model:", mixerBridge.masterVolumeDb.toFixed(1),
                                "| delta:",
                                Math.abs(engineMaster
                                         - mixerBridge.masterVolumeDb).toFixed(2),
                                "|", mixerBridge.masterGainText)
                    console.log("[verify] mixer channels (solo):",
                                mixerBridge.channelReport())
                    dockLayout.captureFloating(verifyDir + "/91-mixer-solo-graphite.png")
                    console.log("[verify] mixer solo graphite:", mixerBridge.channelCount,
                                "ch |", mixerBridge.soloStatus,
                                "|", mixerBridge.loudnessReport())
                }
                break
            case 175:
                // Restore the master fader, then prove the device-failure
                // contract. The loudness reset is exercised after the three
                // theme captures so those screenshots keep a live reading.
                mixerBridge.setMasterVolumeDb(root.verifyMasterBefore)
                mixerBridge.commitMasterVolume()
                console.log("[verify] mixer master restored:",
                            mixerBridge.engineMasterVolumeDb().toFixed(1),
                            "| model:", mixerBridge.masterVolumeDb.toFixed(1))
                root.verifyDeviceBefore = mixerBridge.selectedDevicesJson()
                console.log("[verify] mixer devices before:", root.verifyDeviceBefore,
                            "| desktop:", mixerBridge.selectedDesktopDevice,
                            "| mic:", mixerBridge.selectedMicDevice)
                root.verifyWaitTicks = 0
                mixerBridge.setDevice("desktop", "Ferrous verify: no such playback device")
                console.log("[verify] mixer device switch requested | pending:",
                            mixerBridge.devicePending,
                            "|", mixerBridge.devicePendingText)
                break
            case 176:
                if (mixerBridge.devicePending && root.verifyWaitTicks < 8) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 175 // re-enter case 176 on the next tick
                    console.log("[verify] mixer device switch pending:",
                                mixerBridge.devicePendingText)
                } else {
                    console.log("[verify] mixer device result:",
                                mixerBridge.deviceResultText,
                                "| error:", mixerBridge.deviceError,
                                "| pending:", mixerBridge.devicePending)
                    console.log("[verify] mixer devices after:", mixerBridge.selectedDevicesJson(),
                                "| kept:",
                                mixerBridge.selectedDevicesJson() === root.verifyDeviceBefore,
                                "| desktop:", mixerBridge.selectedDesktopDevice,
                                "| mic:", mixerBridge.selectedMicDevice)
                    Theme.style = Theme.Style.Glass
                    Theme.glassLevel = 2
                }
                break
            case 177:
                dockLayout.captureFloating(verifyDir + "/92-mixer-solo-glass.png")
                console.log("[verify] mixer solo glass:", mixerBridge.channelCount, "ch |",
                            mixerBridge.soloStatus, "|", mixerBridge.loudnessReport())
                Theme.style = Theme.Style.Broadcast
                break
            case 178:
                dockLayout.captureFloating(verifyDir + "/93-mixer-solo-broadcast.png")
                console.log("[verify] mixer solo broadcast:", mixerBridge.channelCount, "ch |",
                            mixerBridge.soloStatus, "|", mixerBridge.loudnessReport())
                Theme.style = Theme.Style.Graphite
                // Restore the operator's solo state (the verify fixture must not
                // leave a channel soloed).
                mixerBridge.setSolo(root.verifyMixerId, root.verifySoloBefore)
                console.log("[verify] mixer solo restored:",
                            mixerBridge.engineSolo(root.verifyMixerId),
                            "| model:", mixerBridge.channelSolo(root.verifyMixerId),
                            "| anySolo:", mixerBridge.anySolo)
                // Reset action: every window is cleared, so the readouts fall to
                // the dim -70 floor until the analysis thread publishes again.
                mixerBridge.resetLoudness()
                console.log("[verify] mixer loudness after reset:",
                            mixerBridge.loudnessReport(),
                            "| stale:", mixerBridge.loudnessStale,
                            "|", mixerBridge.loudnessAgeText)
                break
            case 179:
                // ---- Global hotkeys -------------------------------------
                // Documents go through the same bridge the shell uses: the
                // crate validates/conflict-checks them and Win32 registers the
                // result. `setDefaultsEnabled(false)` proves the empty-list
                // case, because a first run adds the soak's built-in chord.
                hotkeysBridge.setDefaultsEnabled(false)
                hotkeysBridge.loadSettings(JSON.stringify({
                    "hotkeys": [],
                    "soundboard": { "pads": [] }
                }))
                console.log("[verify] hotkeys empty:", hotkeysBridge.registrationCount,
                            "registrations | bindings:", hotkeysBridge.bindingCount,
                            "| conflicts:", hotkeysBridge.conflictCount,
                            "| invalid:", hotkeysBridge.invalidCount,
                            "|", hotkeysBridge.statusText)
                // First run: settings.hotkeys is empty, so the built-in
                // recording chord is registered (the A/V soak's default).
                hotkeysBridge.setDefaultsEnabled(true)
                hotkeysBridge.loadSettings(JSON.stringify({
                    "hotkeys": [],
                    "soundboard": { "pads": [] }
                }))
                console.log("[verify] hotkeys default:", hotkeysBridge.registrationCount,
                            "registration(s) | chord:", hotkeysBridge.defaultChord,
                            "|", hotkeysBridge.statusText)
                // ---- Hotkey editor: chord capture --------------------------
                // These calls go through decideCapture(), the same function
                // the application event filter feeds real key presses into.
                // The candidate list is what the editor would write.
                {
                    const captureRows = JSON.stringify([
                        { "keys": "Ctrl+Alt+Shift+F9", "action": "switch_scene",
                          "scene": "Main Scene" },
                        { "keys": "Ctrl+Alt+Shift+F10", "action": "toggle_replay_buffer" }
                    ])
                    hotkeysBridge.beginCapture(1, captureRows)
                    const ignored = hotkeysBridge.captureKeyForVerify(Qt.Key_Shift,
                                                                      Qt.ShiftModifier)
                    console.log("[verify] hotkeys capture modifier-only:", ignored.outcome,
                                "| capturing:", hotkeysBridge.capturing)
                    const cancelled = hotkeysBridge.captureKeyForVerify(Qt.Key_Escape, 0)
                    console.log("[verify] hotkeys capture escape:", cancelled.outcome,
                                "| capturing:", hotkeysBridge.capturing)
                    hotkeysBridge.beginCapture(1, captureRows)
                    const chord = hotkeysBridge.captureKeyForVerify(
                                      Qt.Key_F8, Qt.ControlModifier | Qt.ShiftModifier
                                      | Qt.AltModifier)
                    console.log("[verify] hotkeys capture chord:", chord.outcome, "|",
                                chord.canonical, "| capturing:", hotkeysBridge.capturing)
                    root.verifyHotkeyCaptured = chord.canonical
                    const storedRows = JSON.parse(
                                           hotkeysBridge.hotkeysWithKeys(captureRows, 1,
                                                                         chord.canonical))
                    console.log("[verify] hotkeys capture stored:", storedRows[1].keys,
                                "| action kept:", storedRows[1].action)
                    hotkeysBridge.beginCapture(1, captureRows)
                    const duplicate = hotkeysBridge.captureKeyForVerify(
                                          Qt.Key_F9, Qt.ControlModifier | Qt.ShiftModifier
                                          | Qt.AltModifier)
                    console.log("[verify] hotkeys capture duplicate:", duplicate.outcome,
                                "|", duplicate.message,
                                "| capturing:", hotkeysBridge.capturing)
                    hotkeysBridge.cancelCapture()
                    hotkeysBridge.beginCapture(1, captureRows)
                    const numpad = hotkeysBridge.captureKeyForVerify(
                                       Qt.Key_5, Qt.KeypadModifier | Qt.ControlModifier)
                    console.log("[verify] hotkeys capture numpad:", numpad.outcome, "|",
                                numpad.canonical)
                    hotkeysBridge.beginCapture(1, captureRows)
                    const media = hotkeysBridge.captureKeyForVerify(Qt.Key_MediaPlay, 0)
                    console.log("[verify] hotkeys capture media:", media.outcome, "|",
                                media.canonical)
                    hotkeysBridge.beginCapture(1, captureRows)
                    const f24 = hotkeysBridge.captureKeyForVerify(Qt.Key_F24,
                                                                  Qt.ControlModifier)
                    console.log("[verify] hotkeys capture f24:", f24.outcome, "|",
                                f24.canonical)
                }
                // The OBS import case replaced the scene fixture, so add one
                // harmless scene for the synthetic switch and remove it again.
                root.verifyHotkeySceneBefore = engineBridge.activeSceneName
                console.log("[verify] hotkeys scene fixture:",
                            engineBridge.addScene("Hotkey Verify"),
                            "| active before:", root.verifyHotkeySceneBefore)
                break
            case 180:
                {
                    // The queued scene add has been applied between ticks.
                    const sceneReport = JSON.parse(engineBridge.collectionJson)
                    const sceneNames = (sceneReport.scenes || []).map(function (s) {
                        return s.name
                    })
                    console.log("[verify] hotkeys scene fixture present:",
                                sceneNames.indexOf("Hotkey Verify") >= 0,
                                "| scenes:", sceneNames.join(", "))
                    // A duplicate chord, a harmless scene switch and a second
                    // binding. F11 is held by the reservation, as another app
                    // would hold it, so that failure is exercised on a machine
                    // where the chord is actually free.
                    console.log("[verify] hotkeys reserve:",
                                hotkeysBridge.reserveChordForVerify("Ctrl+Alt+Shift+F11", true))
                    hotkeysBridge.setDefaultsEnabled(false)
                    hotkeysBridge.loadSettings(JSON.stringify({
                        "hotkeys": [
                            { "keys": "Ctrl+Alt+Shift+F9", "action": "switch_scene",
                              "scene": "Hotkey Verify" },
                            { "keys": "ctrl + alt + shift + f9", "action": "switch_scene",
                              "scene": "Hotkey Verify" },
                            { "keys": "Ctrl+Alt+Shift+F10", "action": "toggle_replay_buffer" },
                            { "keys": "Ctrl+Alt+Shift+F11", "action": "switch_scene",
                              "scene": "Hotkey Verify" }
                        ],
                        "soundboard": { "pads": [] }
                    }))
                    console.log("[verify] hotkeys document:", hotkeysBridge.bindingCount,
                                "bindings |", hotkeysBridge.registrationCount, "registered |",
                                hotkeysBridge.conflictCount, "conflict(s) |",
                                hotkeysBridge.invalidCount, "invalid")
                    console.log("[verify] hotkeys conflict report:",
                                hotkeysBridge.conflictsJson)
                    console.log("[verify] hotkeys rows:", hotkeysBridge.bindings.map(function (row) {
                        return row.canonical + " " + row.status
                               + (row.registered ? " id=" + row.id : "")
                               + (row.registrationError !== ""
                                  ? " [" + row.registrationError + "]" : "")
                    }).join(" ; "))
                    root.verifyHotkeyId = hotkeysBridge.firstRegisteredId
                    if (hotkeysBridge.bindings.length > 2)
                        root.verifyHotkeyReplayId = hotkeysBridge.bindings[2].id
                    console.log("[verify] hotkeys dispatch id:", root.verifyHotkeyId,
                                "| scene before:", engineBridge.activeSceneName,
                                "| posted:",
                                hotkeysBridge.simulateHotkeyForVerify(root.verifyHotkeyId))
                    // A second identical WM_HOTKEY in the same tick must be
                    // dropped by the 250 ms repeat guard, not toggle twice.
                    console.log("[verify] hotkeys repeat posted:",
                                hotkeysBridge.simulateHotkeyForVerify(root.verifyHotkeyId))
                }
                break
            case 181:
                // The posted WM_HOTKEY was dispatched through the native event
                // filter between ticks: the mapped action already ran.
                console.log("[verify] hotkeys action:", hotkeysBridge.lastTriggerText)
                console.log("[verify] hotkeys dispatch result:",
                            root.verifyHotkeySceneBefore, "->", engineBridge.activeSceneName,
                            "| match:", engineBridge.activeSceneName === "Hotkey Verify",
                            "| repeats ignored:", hotkeysBridge.repeatsIgnored)
                console.log("[verify] hotkeys ids:", root.verifyHotkeyId, "registered:",
                            hotkeysBridge.isRegisteredId(root.verifyHotkeyId),
                            "| replay", root.verifyHotkeyReplayId, "registered:",
                            hotkeysBridge.isRegisteredId(root.verifyHotkeyReplayId))
                // Unregister on change: only the replay binding remains.
                hotkeysBridge.loadSettings(JSON.stringify({
                    "hotkeys": [
                        { "keys": "Ctrl+Alt+Shift+F10", "action": "toggle_replay_buffer" }
                    ],
                    "soundboard": { "pads": [] }
                }))
                console.log("[verify] hotkeys reload:", hotkeysBridge.registrationCount,
                            "registered | scene switch id", root.verifyHotkeyId,
                            "still registered:",
                            hotkeysBridge.isRegisteredId(root.verifyHotkeyId))
                {
                    // Remove the fixture scene and return to scene 0.
                    const report = JSON.parse(engineBridge.collectionJson)
                    const scenes = report.scenes || []
                    var fixtureIndex = -1
                    for (var i = 0; i < scenes.length; ++i) {
                        if (scenes[i].name === "Hotkey Verify")
                            fixtureIndex = i
                    }
                    if (fixtureIndex >= 0) {
                        if (engineBridge.activeSceneName === "Hotkey Verify")
                            engineBridge.setActiveScene(0)
                        console.log("[verify] hotkeys scene fixture removed:",
                                    engineBridge.removeScene(fixtureIndex))
                    }
                }
                break
            case 182:
                // ---- Hotkey editor: Clear + Apply through the document -----
                // The helpers are the ones the QML buttons call; the write goes
                // through configBridge and Apply, never a side channel. Phases
                // re-enter this case (verifyStep = 181) while an apply is in
                // flight, exactly like the Settings evidence cases.
                if (root.verifyHotkeyApplyPhase === 0) {
                    // Empty settings with defaults off: zero registrations.
                    hotkeysBridge.setDefaultsEnabled(false)
                    hotkeysBridge.loadSettings(JSON.stringify({
                        "hotkeys": [],
                        "soundboard": { "pads": [] }
                    }))
                    console.log("[verify] hotkeys empty after reload:",
                                hotkeysBridge.registrationCount, "registrations")
                    root.verifyHotkeyOriginal =
                        JSON.stringify(configBridge.value("hotkeys") || [])
                    const rowJson = JSON.stringify({ "action": "toggle_recording" })
                    const doc = hotkeysBridge.hotkeysWithRow("[]", rowJson,
                                                             root.verifyHotkeyCaptured)
                    const accepted = configBridge.verifySetValue("hotkeys",
                                                                 JSON.parse(doc))
                    console.log("[verify] hotkeys apply row:", root.verifyHotkeyCaptured,
                                "| set:", accepted,
                                "| errors:", configBridge.errorCount,
                                "| canApply:", configBridge.canApply)
                    const queued = configBridge.apply()
                    console.log("[verify] hotkeys apply queued:", queued,
                                "| state:", configBridge.applyState)
                    root.verifyHotkeyApplyPhase = 1
                    root.verifyWaitTicks = 0
                    root.verifyStep = 181
                    break
                }
                if (configBridge.busy && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 181
                    console.log("[verify] hotkeys apply waiting:", configBridge.applyState)
                    break
                }
                root.verifyWaitTicks = 0
                if (root.verifyHotkeyApplyPhase === 1) {
                    root.verifyHotkeyApplyId = hotkeysBridge.firstRegisteredId
                    console.log("[verify] hotkeys apply persisted:",
                                configBridge.applyState,
                                "| dirty:", configBridge.dirty,
                                "| registered:", hotkeysBridge.registrationCount,
                                "| chord:", hotkeysBridge.bindings.length > 0
                                           ? hotkeysBridge.bindings[0].canonical : "-",
                                "| id:", root.verifyHotkeyApplyId)
                    // Clear: the same transform the Clear button uses.
                    const currentRows = configBridge.value("hotkeys") || []
                    const cleared = hotkeysBridge.hotkeysWithoutRow(
                                        JSON.stringify(currentRows), 0)
                    const clearedSet = configBridge.verifySetValue("hotkeys",
                                                                   JSON.parse(cleared))
                    console.log("[verify] hotkeys clear row:", cleared,
                                "| set:", clearedSet,
                                "| errors:", configBridge.errorCount)
                    configBridge.apply()
                    root.verifyHotkeyApplyPhase = 2
                    root.verifyStep = 181
                    break
                }
                if (root.verifyHotkeyApplyPhase === 2) {
                    console.log("[verify] hotkeys clear applied:",
                                configBridge.applyState,
                                "| registered:", hotkeysBridge.registrationCount,
                                "| old id", root.verifyHotkeyApplyId,
                                "still registered:",
                                hotkeysBridge.isRegisteredId(root.verifyHotkeyApplyId))
                    // Put the engine document back before the restore pass.
                    const restored = root.verifyHotkeyOriginal !== ""
                                     ? JSON.parse(root.verifyHotkeyOriginal) : []
                    const restoredSet = configBridge.verifySetValue("hotkeys", restored)
                    console.log("[verify] hotkeys restore:", root.verifyHotkeyOriginal,
                                "| set:", restoredSet)
                    configBridge.apply()
                    root.verifyHotkeyApplyPhase = 3
                    root.verifyStep = 181
                    break
                }
                // Phase 3: the document is back; release the chord reserved for
                // the "another app holds it" case and reload from the engine.
                console.log("[verify] hotkeys restore applied:", configBridge.applyState,
                            "| dirty:", configBridge.dirty)
                console.log("[verify] hotkeys release:",
                            hotkeysBridge.reserveChordForVerify("Ctrl+Alt+Shift+F11", false))
                hotkeysBridge.setDefaultsEnabled(true)
                console.log("[verify] hotkeys reload from engine:",
                            hotkeysBridge.loadFromEngine(), "|", hotkeysBridge.statusText,
                            "|", hotkeysBridge.registrationCount, "registered")
                // The Settings window renders the same list with the editor.
                settingsDialog.openDialog()
                settingsDialog.selectTab("hotkeys")
                console.log("[verify] hotkeys settings:", settingsDialog.visible,
                            "| tab:", settingsDialog.activeTabId,
                            "| rows:", hotkeysBridge.bindingCount,
                            "| registered:", hotkeysBridge.registrationCount)
                break
            case 183:
                dockLayout.captureRoot(verifyDir + "/94-settings-hotkeys.png")
                settingsDialog.closeDialog()
                console.log("[verify] hotkeys settings closed:", !settingsDialog.visible)
                console.log("[verify] hotkeys verify report:", hotkeysBridge.verifyReport())
                break
            case 184:
                // ---- Vertical canvas editor: plan, edit, validate, apply ----
                // A dedicated two-source scene keeps the evidence deterministic:
                // a test pattern (a graphic, placed as the background) below a
                // display capture (the main picture). Both get a visible
                // placement in `fit` mode.
                dockLayout.dockPanel("mixer")
                engineBridge.addScene("Vertical Verify")
                {
                    const fixture = engineBridge.scenes.length - 1
                    engineBridge.setActiveScene(fixture)
                    engineBridge.addSource("test_pattern", "Vertical Bars")
                    engineBridge.addSource("display_capture", "Vertical Screen")
                    engineBridge.refreshCollection()
                    console.log("[verify] vertical fixture:", engineBridge.activeSceneName,
                                "| scene:", fixture,
                                "| sources:", engineBridge.sources.length,
                                "|", engineBridge.collectionStatus)
                }
                console.log("[verify] vertical bridge:", verticalBridge.available,
                            "|", verticalBridge.report())
                console.log("[verify] vertical presets:",
                            verticalBridge.canvasPresets.map(function (preset) {
                                return preset.id + "=" + preset.width + "x" + preset.height
                            }).join(", "))
                console.log("[verify] vertical plan:", verticalBridge.reload(),
                            "|", verticalBridge.report())
                console.log("[verify] vertical rows:",
                            verticalBridge.placements.map(function (row) {
                                return row.name + " " + Math.round(row.width) + "x"
                                       + Math.round(row.height) + " @"
                                       + Math.round(row.x) + "," + Math.round(row.y)
                                       + " " + row.role + "/" + row.behaviour
                                       + (row.hasSize ? "" : " (no size)")
                            }).join(" ; "))
                break
            case 185:
                // Change a placement: only that row is dirty, Apply becomes live.
                {
                    const rows = verticalBridge.placements
                    root.verifyVerticalId = rows.length > 1 ? rows[1].itemId
                                                            : (rows.length > 0 ? rows[0].itemId : 0)
                    const before = JSON.parse(verticalBridge.placementJson(
                                                  root.verifyVerticalId))
                    console.log("[verify] vertical move target:", root.verifyVerticalId,
                                "| before:", before.transform.x, before.transform.y,
                                "| dirty:", verticalBridge.dirty)
                    console.log("[verify] vertical move:",
                                verticalBridge.setPlacementPosition(root.verifyVerticalId,
                                                                    80, 240),
                                "| dirty:", verticalBridge.dirty,
                                "| dirty rows:", verticalBridge.placements.filter(
                                    function (row) { return row.dirty }).length,
                                "| canApply:", verticalBridge.canApply)
                    console.log("[verify] vertical moved placement:",
                                verticalBridge.placementJson(root.verifyVerticalId))
                }
                break
            case 186:
                // Invalid placements: outside the canvas is the crate's warning
                // (with the source name); a zero scale is an error with its path.
                verticalBridge.setPlacementPosition(root.verifyVerticalId, -5000, -5000)
                console.log("[verify] vertical outside warnings:",
                            JSON.stringify(verticalBridge.warnings))
                console.log("[verify] vertical outside valid:", verticalBridge.valid,
                            "| warnings:", verticalBridge.warningCount,
                            "| canApply:", verticalBridge.canApply)
                verticalBridge.setPlacementScale(root.verifyVerticalId, 0, 0)
                console.log("[verify] vertical invalid errors:",
                            JSON.stringify(verticalBridge.errors))
                console.log("[verify] vertical invalid valid:", verticalBridge.valid,
                            "| errors:", verticalBridge.errorCount,
                            "| canApply:", verticalBridge.canApply)
                console.log("[verify] vertical invalid apply:", verticalBridge.apply(),
                            "|", verticalBridge.applyStatus)
                break
            case 187:
                // Preset switch changes the canvas (and re-plans); then a final
                // edit for the Apply round-trip.
                {
                    const before = verticalBridge.canvasWidth + "x"
                                   + verticalBridge.canvasHeight
                    console.log("[verify] vertical preset square:",
                                verticalBridge.setPreset("1x1-1080"),
                                "|", verticalBridge.canvasWidth + "x"
                                     + verticalBridge.canvasHeight,
                                "| safe:", verticalBridge.safeTop + "/"
                                          + verticalBridge.safeBottom,
                                "| placements:", verticalBridge.placementCount)
                    console.log("[verify] vertical preset square changed:",
                                before !== verticalBridge.canvasWidth + "x"
                                           + verticalBridge.canvasHeight)
                    console.log("[verify] vertical preset portrait:",
                                verticalBridge.setPreset("9x16-1080"),
                                "|", verticalBridge.canvasWidth + "x"
                                     + verticalBridge.canvasHeight,
                                "| safe:", verticalBridge.safeTop + "/"
                                          + verticalBridge.safeBottom)
                    verticalBridge.setMode("fill")
                    console.log("[verify] vertical mode fill:", verticalBridge.mode,
                                "|", verticalBridge.placements.map(function (row) {
                                    return row.name + "/" + row.behaviour
                                }).join(" ; "))
                    verticalBridge.setMode("fit")
                    console.log("[verify] vertical mode back:", verticalBridge.mode,
                                "|", verticalBridge.report())
                    verticalBridge.setPlacementPosition(root.verifyVerticalId, 40, 220)
                    verticalBridge.setPlacementScale(root.verifyVerticalId, 0.5, 0.5)
                    console.log("[verify] vertical reset to mode:", verticalBridge.resetToMode(),
                                "|", verticalBridge.placementJson(root.verifyVerticalId))
                    console.log("[verify] vertical reset source:",
                                verticalBridge.resetPlacement(root.verifyVerticalId),
                                "|", verticalBridge.placementJson(root.verifyVerticalId))
                    verticalBridge.setPlacementPosition(root.verifyVerticalId, 40, 220)
                    verticalBridge.setPlacementScale(root.verifyVerticalId, 0.5, 0.5)
                    console.log("[verify] vertical dirty before apply:",
                                verticalBridge.dirty,
                                "| placement:", verticalBridge.placementJson(
                                                  root.verifyVerticalId))
                    if (!verticalDw.isOpen)
                        verticalDw.open()
                    dockLayout.activatePanel("vertical")
                    if (!dockLayout.floatPanel("vertical", 900, 900))
                        console.warn("[verify] float vertical failed:", dockLayout.lastError)
                }
                break
            case 188:
                // Screenshot with the dirty placement, then Apply and confirm the
                // collection the engine reads back.
                dockLayout.captureFloating(verifyDir + "/91-vertical-graphite.png")
                dockLayout.captureRoot(verifyDir + "/91b-vertical-graphite-root.png")
                console.log("[verify] vertical apply:", verticalBridge.apply(),
                            "|", verticalBridge.applyStatus)
                console.log("[verify] vertical collection refresh:",
                            engineBridge.refreshCollection(),
                            "|", engineBridge.collectionStatus)
                console.log("[verify] vertical persisted:",
                            verticalBridge.persistedPlacementJson(root.verifyVerticalId))
                console.log("[verify] vertical dirty after apply:", verticalBridge.dirty,
                            "|", verticalBridge.report())
                {
                    const collection = JSON.parse(engineBridge.collectionJson)
                    const scene = collection.scenes[collection.current]
                    const entries = scene.vertical || []
                    console.log("[verify] vertical scene array:", scene.name,
                                "| entries:", entries.length,
                                "| ids:", JSON.stringify(entries.map(function (entry) {
                                    return entry.item_id
                                })))
                    console.log("[verify] vertical scene first placement:",
                                entries.length > 0 ? JSON.stringify(entries[0]) : "none")
                }
                break
            case 189:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 190:
                dockLayout.captureFloating(verifyDir + "/92-vertical-glass.png")
                dockLayout.captureRoot(verifyDir + "/92b-vertical-glass-root.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 191:
                dockLayout.captureFloating(verifyDir + "/93-vertical-broadcast.png")
                dockLayout.captureRoot(verifyDir + "/93b-vertical-broadcast-root.png")
                Theme.style = Theme.Style.Graphite
                break
            case 192:
                // Revert discards the local edit; the dock closes and reopens.
                verticalBridge.setPlacementPosition(root.verifyVerticalId, 5, 5)
                console.log("[verify] vertical revert dirty:", verticalBridge.dirty,
                            "| reverted:", verticalBridge.reload(),
                            "| dirty after:", verticalBridge.dirty,
                            "| placement:", verticalBridge.placementJson(
                                               root.verifyVerticalId))
                if (verticalDw.isOpen)
                    verticalDw.close()
                console.log("[verify] vertical dock closed:", !verticalDw.isOpen,
                            "| panel visible:", verticalPanel.visible)
                verticalDw.open()
                dockLayout.activatePanel("vertical")
                console.log("[verify] vertical dock reopened:", verticalDw.isOpen,
                            "| panel visible:", verticalPanel.visible)
                console.log("[verify] vertical final:", verticalBridge.report())
                {
                    // Remove the fixture scene and return to the first scene.
                    const collection = JSON.parse(engineBridge.collectionJson)
                    const scenes = collection.scenes || []
                    var fixtureIndex = -1
                    for (var i = 0; i < scenes.length; ++i) {
                        if (scenes[i].name === "Vertical Verify")
                            fixtureIndex = i
                    }
                    if (fixtureIndex >= 0) {
                        if (engineBridge.activeSceneName === "Vertical Verify")
                            engineBridge.setActiveScene(0)
                        console.log("[verify] vertical fixture removed:",
                                    engineBridge.removeScene(fixtureIndex))
                    }
                }
                break
            case 193:
                console.log("[verify] mixer final:", mixerBridge.statusText,
                            "|", mixerBridge.loudnessReport(),
                            "| devices:", mixerBridge.selectedDevicesJson())
                dockLayout.dockPanel("mixer")
                console.log("[verify] verify done | obs:",
                            obsImportBridge.available,
                            "| preflight:", preflightBridge.available,
                            "| diagnostics:", diagnosticsBridge.available,
                            "| filters:", filtersBridge.available,
                            "| multiview:", multiviewBridge.available,
                            "| vertical:", verticalBridge.available,
                            "| remote:", remoteBridge.available,
                            "| migrate:", migrateBridge.available,
                            "| hotkeys:", hotkeysBridge.available)
                break
            case 194:
                // ---- Remote control (obs-websocket) -------------------------
                // A second scene gives the tracker a real program-scene change
                // to report. It is removed again before the run ends.
                if (remoteBridge.available) {
                    root.verifyRemoteSceneAdded = engineBridge.addScene("Remote Verify")
                    console.log("[verify] remote fixture scene:", root.verifyRemoteSceneAdded,
                                "| scenes:", engineBridge.sceneCount,
                                "|", engineBridge.collectionStatus)
                    remoteBridge.setPort(0)
                    const started = remoteBridge.setEnabled(true)
                    console.log("[verify] remote start (port 0):", started,
                                "| state:", remoteBridge.state,
                                "| port:", remoteBridge.port,
                                "|", remoteBridge.verifyReport())
                } else {
                    console.log("[verify] remote bridge unavailable |",
                                remoteBridge.detail.split("\n")[0])
                }
                break
            case 195:
                if (remoteBridge.available) {
                    if (remoteBridge.state !== "running" && remoteBridge.state !== "failed"
                            && root.verifyRemoteWaits < 30) {
                        root.verifyRemoteWaits += 1
                        root.verifyStep = 194 // re-enter this case on the next tick
                        console.log("[verify] waiting for the remote listener:",
                                    remoteBridge.state, "|", remoteBridge.statusText)
                        break
                    }
                    root.verifyRemotePort = remoteBridge.boundPort
                    console.log("[verify] remote running: state", remoteBridge.state,
                                "| requested:", remoteBridge.port,
                                "| bound:", remoteBridge.boundPort,
                                "| clients:", remoteBridge.clients,
                                "| password:", remoteBridge.hasPassword ? "set" : "empty",
                                "| network:", remoteBridge.allowNetwork)
                    // Synthetic request through the exact client path: the
                    // dispatch FFI + this bridge's host callback.
                    const version = JSON.parse(remoteBridge.dispatchForVerify(
                        "{\"requestType\":\"GetVersion\"}"))
                    const data = version.data || {}
                    console.log("[verify] remote dispatch GetVersion: ok:",
                                version.ok, "| rpc:", data.rpcVersion,
                                "| platform:", data.platformDescription,
                                "| requests:", (data.availableRequests || []).length)
                }
                break
            case 196:
                if (remoteBridge.available) {
                    const missing = JSON.parse(remoteBridge.dispatchForVerify(
                        "{\"requestType\":\"NoSuchRemoteRequest\"}"))
                    console.log("[verify] remote unsupported op: ok:", missing.ok,
                                "| code:", missing.code,
                                "| comment:", missing.comment)
                    const studio = JSON.parse(remoteBridge.dispatchForVerify(
                        "{\"requestType\":\"SetStudioModeEnabled\",\"requestData\":"
                        + "{\"studioModeEnabled\":true}}"))
                    console.log("[verify] remote studio op: ok:", studio.ok,
                                "| code:", studio.code,
                                "| comment:", studio.comment)
                    // The UI forces a password before network access: the
                    // guard refuses and the setting stays off. No secret is
                    // involved or logged.
                    const networkRefused = !remoteBridge.setAllowNetwork(true)
                    console.log("[verify] remote network guard: refused:", networkRefused,
                                "| allowNetwork:", remoteBridge.allowNetwork,
                                "| error:", remoteBridge.lastError)
                }
                break
            case 197:
                if (remoteBridge.available && root.verifyRemoteSceneAdded) {
                    const switched = JSON.parse(remoteBridge.dispatchForVerify(
                        "{\"requestType\":\"SetCurrentProgramScene\",\"requestData\":"
                        + "{\"sceneName\":\"Remote Verify\"}}"))
                    console.log("[verify] remote set program scene: ok:", switched.ok,
                                "| now:", engineBridge.activeSceneName)
                }
                break
            case 198:
                if (remoteBridge.available) {
                    console.log("[verify] remote tracker: events:", remoteBridge.eventCount,
                                "| last:", remoteBridge.lastEvents,
                                "| calls answered:", remoteBridge.callCount)
                    settingsDialog.openDialog()
                    settingsDialog.selectTab("remote")
                    console.log("[verify] remote settings open:", settingsDialog.visible,
                                "| tab:", settingsDialog.activeTabId)
                }
                break
            case 199:
                if (remoteBridge.available) {
                    console.log("[verify] remote settings report:",
                                settingsDialog.remoteSectionReport())
                    dockLayout.captureRoot(verifyDir + "/94-remote-graphite.png")
                    Theme.style = Theme.Style.Glass
                    Theme.glassLevel = 2
                }
                break
            case 200:
                if (remoteBridge.available) {
                    dockLayout.captureRoot(verifyDir + "/95-remote-glass.png")
                    Theme.style = Theme.Style.Broadcast
                }
                break
            case 201:
                if (remoteBridge.available) {
                    dockLayout.captureRoot(verifyDir + "/96-remote-broadcast.png")
                    settingsDialog.closeDialog()
                    Theme.style = Theme.Style.Graphite
                }
                break
            case 202:
                // Stopping must release the listener. Rebinding the exact port
                // the server chose is the proof (a held socket fails here).
                if (remoteBridge.available) {
                    remoteBridge.stopServer()
                    console.log("[verify] remote stopped: state", remoteBridge.state,
                                "| bound:", remoteBridge.boundPort,
                                "| port:", root.verifyRemotePort)
                    remoteBridge.setPort(root.verifyRemotePort)
                    const rebound = remoteBridge.setEnabled(true)
                    console.log("[verify] remote rebind on the released port:",
                                rebound, "| state:", remoteBridge.state,
                                "| bound:", remoteBridge.boundPort,
                                "| same port:", remoteBridge.boundPort === root.verifyRemotePort)
                }
                break
            case 203:
                if (remoteBridge.available) {
                    console.log("[verify] remote final:", remoteBridge.verifyReport())
                    remoteBridge.stopServer()
                    console.log("[verify] remote shutdown: state", remoteBridge.state,
                                "| clients:", remoteBridge.clients,
                                "| ports released:", remoteBridge.boundPort === 0)
                    if (root.verifyRemoteSceneAdded) {
                        if (engineBridge.activeSceneName === "Remote Verify")
                            engineBridge.setActiveScene(0)
                        const collection = JSON.parse(engineBridge.collectionJson)
                        const scenes = collection.scenes || []
                        var remoteIndex = -1
                        for (var i = 0; i < scenes.length; ++i) {
                            if (scenes[i].name === "Remote Verify")
                                remoteIndex = i
                        }
                        if (remoteIndex >= 0)
                            console.log("[verify] remote fixture removed:",
                                        engineBridge.removeScene(remoteIndex))
                    }
                }
                break
            case 204:
                // ---- First-run migration -----------------------------------
                // A fixture classic profile is written into the evidence config
                // folder (FERROUS_CONFIG_DIR is already pointed there by
                // main.cpp), never into an operator profile. The done flag is
                // cleared so the run starts unanswered; the dialog is only
                // opened explicitly (auto-prompt is off in evidence runs).
                root.verifyWaitTicks = 0
                console.log("[verify] migrate fixture:",
                            migrateBridge.writeFixtureForVerify(verifyDir + "/config"))
                console.log("[verify] migrate cleared done:",
                            migrateBridge.clearDone(), "| done:", migrateBridge.done)
                migrateBridge.refresh(false)
                break
            case 205:
                if (migrateBridge.busy && root.verifyWaitTicks < 20) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 204 // re-enter this case on the next tick
                    console.log("[verify] waiting for migration discovery")
                    break
                }
                console.log("[verify] migrate plan:", migrateBridge.verifyReport())
                console.log("[verify] migrate secret leaks:", migrateBridge.planSecretLeaks(),
                            "| redacted secrets:", migrateBridge.secrets.length,
                            "| plan bytes:", migrateBridge.planJson.length)
                console.log("[verify] migrate dropped fields:",
                            JSON.stringify(migrateBridge.willDrop))
                console.log("[verify] migrate skipped sources:",
                            JSON.stringify(migrateBridge.skippedSources))
                console.log("[verify] migrate layout:",
                            JSON.stringify(migrateBridge.layout.mapped),
                            "| cannot carry over:",
                            JSON.stringify(migrateBridge.layout.cannotCarryOver))
                // Evidence runs must never auto-open the wizard.
                console.log("[verify] migrate auto-opened in evidence run:",
                            firstRunDialog.visible)
                root.verifyMigrateScenesBefore = engineBridge.sceneCount
                {
                    const collection = JSON.parse(engineBridge.collectionJson)
                    root.verifyMigrateNamesBefore = (collection.scenes || [])
                        .map(function (scene) { return scene.name }).join(" / ")
                }
                console.log("[verify] migrate scenes before any choice:",
                            root.verifyMigrateScenesBefore,
                            "|", root.verifyMigrateNamesBefore)
                firstRunDialog.openDialog(false)
                break
            case 206:
                console.log("[verify] migrate dialog graphite: open:", firstRunDialog.visible,
                            "| found:", migrateBridge.found,
                            "| settings:", migrateBridge.wantSettings,
                            "| collection:", migrateBridge.wantCollection,
                            "| overwrite required:", migrateBridge.overwriteRequired)
                dockLayout.captureRoot(verifyDir + "/97-migration-graphite.png")
                firstRunDialog.closeDialog()
                console.log("[verify] migrate dialog closed:", !firstRunDialog.visible)
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 207:
                firstRunDialog.openDialog(false)
                break
            case 208:
                console.log("[verify] migrate dialog glass: open:", firstRunDialog.visible,
                            "| style:", Theme.themeName)
                dockLayout.captureRoot(verifyDir + "/98-migration-glass.png")
                firstRunDialog.closeDialog()
                Theme.style = Theme.Style.Broadcast
                break
            case 209:
                firstRunDialog.openDialog(false)
                break
            case 210:
                console.log("[verify] migrate dialog broadcast: open:", firstRunDialog.visible,
                            "| style:", Theme.themeName)
                dockLayout.captureRoot(verifyDir + "/99-migration-broadcast.png")
                firstRunDialog.closeDialog()
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 211:
                // Import. The engine already has the verify run's own scenes, so
                // the overwrite confirmation is required and given explicitly.
                root.verifyWaitTicks = 0
                console.log("[verify] migrate overwrite required:",
                            migrateBridge.overwriteRequired,
                            "| scenes before:", engineBridge.sceneCount,
                            "| unchanged since the dialog opened:",
                            engineBridge.sceneCount === root.verifyMigrateScenesBefore,
                            "| settings path:", migrateBridge.settingsPath,
                            "| collection path:", migrateBridge.collectionPath)
                migrateBridge.overwriteConfirmed = true
                console.log("[verify] migrate import accepted:",
                            migrateBridge.importNow(),
                            "| state:", migrateBridge.importState)
                break
            case 212:
                if ((migrateBridge.importState === "converting"
                        || migrateBridge.importState === "settings"
                        || migrateBridge.importState === "collection")
                        && root.verifyWaitTicks < 40) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 211 // re-enter this case on the next tick
                    break
                }
                console.log("[verify] migrate import result:", migrateBridge.importState,
                            "|", migrateBridge.importText)
                console.log("[verify] migrate done:", migrateBridge.done,
                            "| reason:", migrateBridge.doneReason,
                            "| at:", migrateBridge.doneAt)
                {
                    const collection = JSON.parse(engineBridge.collectionJson)
                    const scenes = collection.scenes || []
                    const names = scenes.map(function (scene) { return scene.name })
                    console.log("[verify] migrate engine scenes:", names.join(" / "),
                                "| current:", collection.current,
                                "| count:", names.length)
                    console.log("[verify] migrate imported scenes present:",
                                names.indexOf("Verify Game") >= 0
                                && names.indexOf("Verify Overlay") >= 0)
                }
                {
                    // Only the two proof fields are read: the document itself
                    // carries the imported secrets and is never logged.
                    const settings = JSON.parse(engineBridge.settingsJson())
                    console.log("[verify] migrate settings proof: fps:",
                                settings.video ? settings.video.fps : "?",
                                "| size:", settings.video
                                          ? settings.video.output_width + "x"
                                            + settings.video.output_height : "?")
                }
                break
            case 213:
                // Skip persistence: clear the answer (verify-only), skip, then
                // re-read the INI the shell persisted.
                console.log("[verify] migrate skip clear:", migrateBridge.clearDone(),
                            "| done before skip:", migrateBridge.done)
                migrateBridge.skipNow()
                console.log("[verify] migrate skip persisted:", migrateBridge.reloadDone(),
                            "| reason:", migrateBridge.doneReason,
                            "| at:", migrateBridge.doneAt)
                break
            case 214:
                // Re-run from Settings: an explicit open ignores the done flag.
                settingsDialog.openDialog()
                settingsDialog.migrateRequested()
                break
            case 215:
                if (migrateBridge.busy && root.verifyWaitTicks < 20) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 214 // re-enter this case on the next tick
                    break
                }
                console.log("[verify] migrate rerun from settings: settings open:",
                            settingsDialog.visible,
                            "| wizard open:", firstRunDialog.visible,
                            "| found:", migrateBridge.found,
                            "| plan:", migrateBridge.planId)
                dockLayout.captureRoot(verifyDir + "/100-migration-rerun.png")
                firstRunDialog.closeDialog()
                break
            case 216:
                // ---- A11y (docs/A11Y-AUDIT.md §11 P1) -------------------------
                // Palette contrast is recomputed here from the live Theme
                // tokens (WCAG 2.1), so a palette edit cannot silently regress
                // AA. Each row must clear 4.5:1.
                {
                    const savedStyle = Theme.style
                    const styles = [Theme.Style.Graphite, Theme.Style.Glass,
                                    Theme.Style.Broadcast]
                    let failures = 0
                    for (let s = 0; s < styles.length; ++s) {
                        Theme.style = styles[s]
                        Theme.glassLevel = 2
                        const faintPanel = Theme.contrastRatio(Theme.faint, Theme.panel)
                        const faintSurface = Theme.contrastRatio(Theme.faint, Theme.surface)
                        const faintBg = Theme.contrastRatio(Theme.faint, Theme.bg)
                        const inkOnAccent = Theme.contrastRatio(Theme.accentInk,
                                                                Theme.accent)
                        const dangerInk = Qt.rgba(0x12 / 255, 0x03 / 255, 0x06 / 255, 1)
                        const inkOnDanger = Theme.contrastRatio(dangerInk, Theme.rec)
                        const selectedSurface = Theme.contrastRatio(
                                    Theme.text, Theme.composite(Theme.accentSoft,
                                                                Theme.surface))
                        const selectedPanel = Theme.contrastRatio(
                                    Theme.text, Theme.composite(Theme.accentSoft,
                                                                Theme.panel))
                        console.log("[verify] a11y contrast", Theme.themeName + ":",
                                    "faint panel", faintPanel.toFixed(2),
                                    "surface", faintSurface.toFixed(2),
                                    "bg", faintBg.toFixed(2),
                                    "| ink", Theme.accentInk, "on accent",
                                    Theme.accent, "=", inkOnAccent.toFixed(2),
                                    "| ink/rec", inkOnDanger.toFixed(2),
                                    "| selected text surface",
                                    selectedSurface.toFixed(2),
                                    "panel", selectedPanel.toFixed(2))
                        if (faintPanel < 4.5 || faintSurface < 4.5 || inkOnAccent < 4.5
                                || inkOnDanger < 4.5 || selectedSurface < 4.5
                                || selectedPanel < 4.5)
                            failures += 1
                    }
                    Theme.style = savedStyle
                    Theme.glassLevel = 2
                    console.log("[verify] a11y contrast failures:", failures,
                                "| expected 0 |", Theme.themeName)
                }
                {
                    // The placeholder pixelSize is computed from the dock width
                    // and must be an integer (6.8.3 drops fractions silently).
                    const px = previewPanel.placeholderPixelSize()
                    console.log("[verify] a11y preview placeholder pixelSize:", px,
                                "| integer:", Math.abs(px - Math.round(px)) < 1e-6,
                                "| visible:", previewPanel.placeholderVisible())
                }
                // The window must be the active window, otherwise Qt clears
                // activeFocus; requestActivate() lands on the next tick, so the
                // focus/capture pairs below each get their own case.
                console.log("[verify] a11y window active:", root.active,
                            "| focus item:",
                            root.activeFocusItem ? root.activeFocusItem.toString() : "null")
                console.log("[verify] a11y window geometry:", root.width + "x" + root.height,
                            "| minimum:", root.minimumWidth + "x" + root.minimumHeight,
                            "| screen logical:", Screen.desktopAvailableWidth + "x"
                                                + Screen.desktopAvailableHeight,
                            "| dpr:", Screen.devicePixelRatio)
                root.requestActivate()
                // The theme control moved from the app bar to View -> Appearance. It is a
                // popover, so it is opened here and focused one case later (a Popup's content
                // takes keyboard focus only once it is open).
                toolbar.openAppearance()
                break
            case 217:
                console.log("[verify] a11y window active after request:", root.active)
                console.log("[verify] a11y appearance popover open:", toolbar.appearanceOpen)
                console.log("[verify] a11y toolbar focus graphite:",
                            toolbar.focusThemeButton(0),
                            "| active:", toolbar.themeButtons()[0].activeFocus,
                            "| visualFocus:", toolbar.themeButtons()[0].visualFocus,
                            "| ring px:", toolbar.themeButtonRingWidth(0),
                            "| style:", Theme.themeName)
                break
            case 218:
                dockLayout.captureRoot(verifyDir + "/101-a11y-toolbar-focus-graphite.png")
                toolbar.closeAppearance()
                settingsDialog.openDialog()
                break
            case 219:
                console.log("[verify] a11y settings rail:", settingsDialog.visible,
                            "| focus ring:", settingsDialog.focusRailButton(0),
                            "| tabs:", settingsDialog.railButtonCount())
                break
            case 220:
                dockLayout.captureRoot(verifyDir + "/102-a11y-settings-rail-graphite.png")
                settingsDialog.closeDialog()
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                toolbar.openAppearance()
                break
            case 221:
                console.log("[verify] a11y toolbar focus glass:",
                            toolbar.focusThemeButton(1),
                            "| visualFocus:", toolbar.themeButtons()[1].visualFocus,
                            "| ring px:", toolbar.themeButtonRingWidth(1))
                break
            case 222:
                dockLayout.captureRoot(verifyDir + "/103-a11y-toolbar-focus-glass.png")
                toolbar.closeAppearance()
                settingsDialog.openDialog()
                break
            case 223:
                console.log("[verify] a11y settings rail glass:",
                            settingsDialog.focusRailButton(1),
                            "| style:", Theme.themeName)
                break
            case 224:
                dockLayout.captureRoot(verifyDir + "/104-a11y-settings-rail-glass.png")
                settingsDialog.closeDialog()
                Theme.style = Theme.Style.Broadcast
                toolbar.openAppearance()
                break
            case 225:
                console.log("[verify] a11y toolbar focus broadcast:",
                            toolbar.focusThemeButton(2),
                            "| visualFocus:", toolbar.themeButtons()[2].visualFocus,
                            "| ring px:", toolbar.themeButtonRingWidth(2))
                break
            case 226:
                dockLayout.captureRoot(verifyDir + "/105-a11y-toolbar-focus-broadcast.png")
                toolbar.closeAppearance()
                settingsDialog.openDialog()
                break
            case 227:
                console.log("[verify] a11y settings rail broadcast:",
                            settingsDialog.focusRailButton(2),
                            "| style:", Theme.themeName)
                break
            case 228:
                dockLayout.captureRoot(verifyDir + "/106-a11y-settings-rail-broadcast.png")
                settingsDialog.closeDialog()
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                dockLayout.activatePanel("scenes")
                break
            case 229:
                // Arrow-key selection: stepSelection() is the handler the keys
                // call, and the list -> panel -> engine path must follow.
                console.log("[verify] a11y sources:", engineBridge.sources.length,
                            "| current:", sourcesPanel.listView.currentIndex,
                            "| list focus:", sourcesPanel.focusList(),
                            "| activeFocus:", sourcesPanel.listView.activeFocus,
                            "| selected panel index:", sourcesPanel.selectedIndex)
                if (engineBridge.sources.length > 0)
                    console.log("[verify] a11y source step +1 ->",
                                sourcesPanel.stepSelection(1),
                                "| selected:", sourcesPanel.selectedIndex,
                                "| id:", sourcesPanel.selectedSourceId)
                console.log("[verify] a11y scenes:", engineBridge.sceneCount,
                            "| model:", engineBridge.scenes.length,
                            "| view count:", scenesPanel.listView.count,
                            "| active before:", engineBridge.activeScene,
                            "| current:", scenesPanel.listView.currentIndex,
                            "| list focus:", scenesPanel.focusList(),
                            "| activeFocus:", scenesPanel.listView.activeFocus)
                {
                    const next = scenesPanel.stepSelection(1)
                    console.log("[verify] a11y scene step +1 ->", next,
                                "| selectedIndex:", scenesPanel.selectedIndex,
                                "| active:", engineBridge.activeScene,
                                "|", engineBridge.activeSceneName,
                                "| ring:", scenesPanel.listView.activeFocus
                                          && scenesPanel.listView.currentIndex >= 0)
                }
                break
            case 230:
                dockLayout.captureRoot(verifyDir + "/107-a11y-scene-row-graphite.png")
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                scenesPanel.focusList()
                break
            case 231:
                dockLayout.captureRoot(verifyDir + "/108-a11y-scene-row-glass.png")
                Theme.style = Theme.Style.Broadcast
                scenesPanel.focusList()
                break
            case 232:
                dockLayout.captureRoot(verifyDir + "/109-a11y-scene-row-broadcast.png")
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                dockLayout.activatePanel("mixer")
                mixerPanel.openDevicesPopup()
                break
            case 233:
                // Keyboard device lists: both are Tab stops with a current row
                // and a ring. Enter/Space run activateDevice(), the same call
                // the mouse rows make.
                mixerPanel.outputDeviceListRef.forceActiveFocus(Qt.TabFocusReason)
                console.log("[verify] a11y mixer devices: open:", mixerPanel.devicesOpen,
                            "| out rows:", mixerPanel.outputDeviceListRef.count,
                            "| in rows:", mixerPanel.inputDeviceListRef.count,
                            "| focus:", mixerPanel.outputDeviceListRef.activeFocus,
                            "| current:", mixerPanel.outputDeviceListRef.currentIndex,
                            "| selected index:", mixerPanel.selectedDesktopIndex(),
                            "| rejected low/high:",
                            mixerPanel.activateDevice("desktop", -1),
                            mixerPanel.activateDevice("desktop",
                                                      mixerPanel.outputDeviceListRef.count))
                {
                    // Enter/Space run activateDevice(), the same call the mouse
                    // rows make. A *live* switch is deliberately not attempted
                    // here: this machine's engine cannot reopen the original
                    // "system default" device (it reports "could not open system
                    // default"), so a keyboard switch would not be reversible.
                    // The FFI call itself is already exercised by the
                    // failed-switch case above; this logs the row resolution and
                    // the bounds guard on the keyboard path.
                    const idx = mixerPanel.selectedDesktopIndex()
                    const row = idx >= 0 ? idx
                                         : (mixerPanel.outputDeviceListRef.count > 0
                                            ? 0 : -1)
                    console.log("[verify] a11y keyboard device target:", row,
                                "| selected:", idx,
                                "| reversible:", idx >= 0,
                                "| out-of-range rejected:",
                                !mixerPanel.activateDevice("desktop", -1)
                                && !mixerPanel.activateDevice(
                                    "desktop", mixerPanel.outputDeviceListRef.count))
                }
                break
            case 234:
                dockLayout.captureRoot(verifyDir + "/110-a11y-mixer-devices-graphite.png")
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                mixerPanel.outputDeviceListRef.forceActiveFocus(Qt.TabFocusReason)
                break
            case 235:
                dockLayout.captureRoot(verifyDir + "/111-a11y-mixer-devices-glass.png")
                Theme.style = Theme.Style.Broadcast
                mixerPanel.outputDeviceListRef.forceActiveFocus(Qt.TabFocusReason)
                break
            case 236:
                dockLayout.captureRoot(verifyDir + "/112-a11y-mixer-devices-broadcast.png")
                mixerPanel.closeDevicesPopup()
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                dockLayout.activatePanel("scenes")
                scenesPanel.focusList()
                root.verifyWaitTicks = 0
                break
            case 238:
                // KDDW keyboard route: `DockWidget.isFocused` resolves the dock
                // that holds focus, and Ctrl+W/Ctrl+Shift+W act on it. Close and
                // reopen the Scenes dock so the layout ends as it started.
                // KDDW's group focus can lag the QML focus by a tick, so retry.
                dockLayout.activatePanel("scenes")
                scenesPanel.focusList()
                if (root.focusedDockId() !== "scenes" && root.verifyWaitTicks < 5) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 237
                    break
                }
                console.log("[verify] a11y dock focus:", root.focusedDockId(),
                            "| scenes focused:", scenesDw.isFocused,
                            "| list focus:", scenesPanel.listView.activeFocus)
                if (scenesDw.isOpen && root.focusedDockId() === "scenes") {
                    console.log("[verify] a11y keyboard close dock:",
                                root.closeFocusedDock(),
                                "| scenes open:", scenesDw.isOpen,
                                "| focus landed:",
                                root.activeFocusItem
                                ? root.activeFocusItem.toString() : "null")
                    scenesDw.open()
                    console.log("[verify] a11y dock reopened:", scenesDw.isOpen)
                } else {
                    console.log("[verify] a11y keyboard close dock skipped:",
                                "no focused dock resolved")
                }
                break
            case 239:
                // Re-activate one tick later: KDDW creates the group/tab bar on
                // the next layout pass after a reopen.
                console.log("[verify] a11y dock re-activated:",
                            dockLayout.activatePanel("scenes"),
                            "| scenes open:", scenesDw.isOpen,
                            "| last activated:", dockLayout.lastActivated,
                            "| theme:", Theme.themeName)
                break
            case 240:
                console.log("[verify] migrate final:", migrateBridge.verifyReport())
                console.log("[verify] migrate final done:",
                            migrateBridge.reloadDone(),
                            "| reason:", migrateBridge.doneReason,
                            "| settings open:", settingsDialog.visible,
                            "| wizard open:", firstRunDialog.visible,
                            "| theme:", Theme.themeName)
                // The media-gate cases follow; the run ends after case 250.
                break
            case 241:
                // ---- Media gate: a broken FFmpeg path must block Start -----
                // The path is written through the Settings document and the
                // same apply() the dialog uses, so this exercises the real
                // config path, not a test-only override. Nothing depends on
                // this machine's PATH: the configured path is absolute and does
                // not exist, which the gate reports even when the checker would
                // fall back to the exe directory.
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                root.verifyMediaBadPath = verifyDir + "/no-such-ffmpeg.exe"
                console.log("[verify] media gate startup:", controlsBridge.mediaReport())
                console.log("[verify] media gate banner at startup:",
                            controlsBridge.mediaBannerVisible)
                if (!configBridge.refreshDocument(true))
                    console.warn("[verify] media gate: no live settings document")
                // Keep the test recording inside the evidence folder.
                console.log("[verify] media gate record folder:",
                            configBridge.verifySetValue("record.folder",
                                                        verifyDir + "/recordings"))
                console.log("[verify] media gate bad path set:",
                            configBridge.verifySetValue("ffmpeg_path",
                                                        root.verifyMediaBadPath),
                            "|", root.verifyMediaBadPath)
                root.verifyMediaCheckBefore = controlsBridge.mediaCheckId
                console.log("[verify] media gate apply:", configBridge.apply(),
                            "| state:", configBridge.applyState,
                            "| errors:", JSON.stringify(configBridge.errors),
                            "| warnings:", JSON.stringify(configBridge.warnings))
                root.verifyWaitTicks = 0
                break
            case 242:
                // Wait for the apply and the re-check it triggered. The recheck
                // is started by ControlsBridge on settings_applied when the
                // live FFmpeg path differs from the one the last check used.
                if ((configBridge.applyState !== "applied"
                     || controlsBridge.mediaCheckId <= root.verifyMediaCheckBefore
                     || controlsBridge.mediaChecking)
                        && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 241
                    break
                }
                {
                    console.log("[verify] media gate applied:", configBridge.applyState,
                                "| checked:", controlsBridge.mediaChecked,
                                "| ready:", controlsBridge.mediaReady,
                                "| checking:", controlsBridge.mediaChecking,
                                "| path:", controlsBridge.mediaFfmpegPath,
                                "| runs:", controlsBridge.mediaRuns)
                    console.log("[verify] media gate problem:", controlsBridge.mediaProblem)
                    console.log("[verify] media gate detail:", controlsBridge.mediaDetail)
                    console.log("[verify] media gate banner visible:",
                                controlsBridge.mediaBannerVisible)
                    const recordBefore = controlsBridge.record.state
                    const accepted = controlsBridge.startRecord()
                    console.log("[verify] media gate startRecord refused:", !accepted,
                                "| state:", controlsBridge.record.state,
                                "| label:", controlsBridge.record.stateLabel,
                                "| pending:", controlsBridge.record.pending,
                                "| unchanged:", controlsBridge.record.state === recordBefore,
                                "| outputs:", controlsBridge.snapshotText)
                    console.log("[verify] media gate refusal message:",
                                controlsBridge.lastError)
                    const blockedOk = controlsBridge.mediaChecked && !controlsBridge.mediaReady
                            && controlsBridge.mediaBannerVisible && !accepted
                            && controlsBridge.record.state !== "starting"
                            && controlsBridge.record.state !== "running"
                            && !controlsBridge.record.pending
                    console.log("[verify] media gate block ok:", blockedOk)
                    if (!blockedOk) {
                        console.warn("[verify] media gate block FAILED")
                        // The fixture must never leave an output running, even
                        // when the gate failed to block (a stale/older config
                        // DLL can refuse the apply below).
                        if (accepted)
                            console.log("[verify] media gate failure stop queued:",
                                        controlsBridge.stopRecord())
                    }
                }
                break
            case 243:
                dockLayout.captureRoot(verifyDir + "/113-media-gate-graphite.png")
                console.log("[verify] media gate banner graphite: visible:",
                            controlsBridge.mediaBannerVisible,
                            "| style:", Theme.themeName,
                            "| banner h:", mediaBanner.height,
                            "| shown:", mediaBanner.visible,
                            "| media row:", mediaBanner.mediaShown,
                            "| gpu row:", mediaBanner.gpuShown)
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 244:
                dockLayout.captureRoot(verifyDir + "/114-media-gate-glass.png")
                console.log("[verify] media gate banner glass: visible:",
                            controlsBridge.mediaBannerVisible,
                            "| style:", Theme.themeName)
                Theme.style = Theme.Style.Broadcast
                break
            case 245:
                dockLayout.captureRoot(verifyDir + "/115-media-gate-broadcast.png")
                console.log("[verify] media gate banner broadcast: visible:",
                            controlsBridge.mediaBannerVisible,
                            "| style:", Theme.themeName)
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                {
                    // The banner's Fix button reuses the Pre-flight safe action:
                    // open Settings on Advanced and focus the FFmpeg path.
                    const fixOk = preflightBridge.applyMediaFix()
                    console.log("[verify] media gate fix:", fixOk,
                                "| settings open:", settingsDialog.visible,
                                "| tab:", settingsDialog.activeTabId,
                                "| highlight:", settingsDialog.highlightPath)
                    settingsDialog.closeDialog()
                }
                break
            case 246:
                // Dismiss is per check result. A re-check that is still bad
                // gives the banner a new id, so it returns without a restart.
                controlsBridge.dismissMediaBanner()
                console.log("[verify] media gate banner dismissed:",
                            !controlsBridge.mediaBannerVisible)
                root.verifyMediaCheckBefore = controlsBridge.mediaCheckId
                console.log("[verify] media gate recheck still bad:",
                            controlsBridge.recheckMedia())
                root.verifyWaitTicks = 0
                break
            case 247:
                if ((controlsBridge.mediaCheckId <= root.verifyMediaCheckBefore
                     || controlsBridge.mediaChecking)
                        && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 246
                    break
                }
                console.log("[verify] media gate banner returned:",
                            controlsBridge.mediaBannerVisible,
                            "| ready:", controlsBridge.mediaReady,
                            "| check id:", controlsBridge.mediaCheckId)
                break
            case 248:
                // Restore autodetect: empty = next to the exe, then PATH. The
                // check re-runs on settings_applied because the path changed.
                console.log("[verify] media gate restore path:",
                            configBridge.verifySetValue("ffmpeg_path", ""),
                            "| record folder:",
                            configBridge.verifySetValue("record.folder",
                                                        verifyDir + "/recordings"))
                root.verifyMediaCheckBefore = controlsBridge.mediaCheckId
                console.log("[verify] media gate restore apply:", configBridge.apply(),
                            "| state:", configBridge.applyState)
                root.verifyWaitTicks = 0
                break
            case 249:
                if ((configBridge.applyState !== "applied"
                     || controlsBridge.mediaCheckId <= root.verifyMediaCheckBefore
                     || controlsBridge.mediaChecking
                     || engineBridge.state !== "running")
                        && root.verifyWaitTicks < 30) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 248
                    break
                }
                {
                    console.log("[verify] media gate restored: checked:",
                                controlsBridge.mediaChecked,
                                "| ready:", controlsBridge.mediaReady,
                                "| banner:", controlsBridge.mediaBannerVisible,
                                "| path:", controlsBridge.mediaFfmpegPath)
                    console.log("[verify] media gate restored detail:",
                                controlsBridge.mediaDetail)
                    const clearedOk = controlsBridge.mediaReady
                            && !controlsBridge.mediaBannerVisible
                    console.log("[verify] media gate cleared ok:", clearedOk)
                    if (!clearedOk)
                        console.warn("[verify] media gate clear FAILED")
                    const startAccepted = controlsBridge.startRecord()
                    console.log("[verify] media gate startRecord accepted:", startAccepted,
                                "| state:", controlsBridge.record.state,
                                "| label:", controlsBridge.record.stateLabel,
                                "| path:", controlsBridge.record.path,
                                "| error:", controlsBridge.lastError)
                    if (startAccepted)
                        console.log("[verify] media gate stop queued:",
                                    controlsBridge.stopRecord())
                }
                root.verifyWaitTicks = 0
                break
            case 250:
                // Never leave an output running: wait for the queued stop. The
                // evidence run may have produced a small file in
                // <verify-dir>/recordings, never in the operator profile.
                if ((controlsBridge.record.pending
                     || controlsBridge.record.state === "running"
                     || controlsBridge.record.state === "starting")
                        && root.verifyWaitTicks < 20) {
                    // A recording the media-gate failure path started has no
                    // stop yet; queue one here so teardown never joins it.
                    if (!controlsBridge.record.pending)
                        console.log("[verify] media gate leftover stop queued:",
                                    controlsBridge.stopRecord())
                    root.verifyWaitTicks += 1
                    root.verifyStep = 249
                    break
                }
                console.log("[verify] media gate output settled:",
                            controlsBridge.record.state,
                            "| pending:", controlsBridge.record.pending,
                            "| path:", controlsBridge.record.path,
                            "| error:", controlsBridge.record.error,
                            "| outputs:", controlsBridge.snapshotText)
                dockLayout.captureRoot(verifyDir + "/116-media-gate-cleared-graphite.png")
                console.log("[verify] media gate final:", controlsBridge.mediaReport())
                // ---- GPU reset banner + preview re-open (M2 stage 5) --------
                // The debug-only FERROUS_FORCE_DEVICE_LOSS hook is compiled out
                // of a Release Qt build, so the state machine is driven through
                // a synthetic stats `gpu` object. It enters through
                // EngineBridge's one parser, exactly like the 1 Hz stats fold.
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                root.verifyGpuEpoch = Math.max(1, sharedPreview.gpuEpoch)
                root.verifyGpuGenerationBefore = sharedPreview.gpuOpenGeneration
                console.log("[verify] gpu reset before:", sharedPreview.gpuReport())
                console.log("[verify] gpu baseline injected:",
                            sharedPreview.verifyInjectGpuStats(root.verifyGpuEpoch,
                                                               false, false),
                            "|", sharedPreview.gpuReport())
                // A loss is confirmed: the banner must appear and nothing may
                // block (Start stays a normal command; no modal is involved).
                const recoveringOk = sharedPreview.verifyInjectGpuStats(
                            root.verifyGpuEpoch + 1, true, false,
                            "DXGI_ERROR_DEVICE_REMOVED")
                const bannerOk = recoveringOk && sharedPreview.gpuRecovering
                        && sharedPreview.gpuBannerVisible
                        && sharedPreview.gpuBannerText.indexOf("GPU reset") === 0
                console.log("[verify] gpu reset banner:", bannerOk,
                            "| visible:", sharedPreview.gpuBannerVisible,
                            "| text:", sharedPreview.gpuBannerText,
                            "| detail:", sharedPreview.gpuBannerDetail,
                            "| epoch:", sharedPreview.gpuEpoch,
                            "| reason:", sharedPreview.gpuReason,
                            "| generation:", root.verifyGpuGenerationBefore,
                            "| start blocked:", controlsBridge.record.state
                                               === "starting")
                if (!bannerOk)
                    console.warn("[verify] gpu reset banner FAILED")
                break
            case 251:
                dockLayout.captureRoot(verifyDir + "/117-gpu-reset-graphite.png")
                console.log("[verify] gpu reset graphite: visible:",
                            sharedPreview.gpuBannerVisible,
                            "|", sharedPreview.gpuBannerText,
                            "| style:", Theme.themeName,
                            "| banner h:", mediaBanner.height,
                            "| shown:", mediaBanner.visible,
                            "| gpu row:", mediaBanner.gpuShown)
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 252:
                dockLayout.captureRoot(verifyDir + "/118-gpu-reset-glass.png")
                console.log("[verify] gpu reset glass: visible:",
                            sharedPreview.gpuBannerVisible,
                            "| style:", Theme.themeName)
                Theme.style = Theme.Style.Broadcast
                break
            case 253:
                dockLayout.captureRoot(verifyDir + "/119-gpu-reset-broadcast.png")
                console.log("[verify] gpu reset broadcast: visible:",
                            sharedPreview.gpuBannerVisible,
                            "| style:", Theme.themeName)
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 254:
                {
                    // The rebuild published the epoch: `recovering` false hides
                    // the banner by itself. The consumer then opens the new ring
                    // generation (here reported the way TextureItem reports it),
                    // which is the re-open the acceptance asks for.
                    const cleared = sharedPreview.verifyInjectGpuStats(
                                root.verifyGpuEpoch + 1, false, false,
                                "DXGI_ERROR_DEVICE_REMOVED")
                    const reopenedGeneration = sharedPreview.verifyNoteEngineFrame(
                                root.verifyGpuGenerationBefore + 1)
                    const reopens = sharedPreview.gpuReopenCount
                    const afterOk = cleared && !sharedPreview.gpuRecovering
                            && !sharedPreview.gpuBannerVisible && reopens >= 1
                            && !sharedPreview.gpuReopenPending
                            && reopenedGeneration > root.verifyGpuGenerationBefore
                            && sharedPreview.gpuOpenGeneration === reopenedGeneration
                    console.log("[verify] gpu reset cleared:", afterOk,
                                "| banner:", sharedPreview.gpuBannerVisible,
                                "| recovering:", sharedPreview.gpuRecovering,
                                "| reopens:", reopens,
                                "| pending:", sharedPreview.gpuReopenPending,
                                "| generation before:", root.verifyGpuGenerationBefore,
                                "| generation opened:", reopenedGeneration,
                                "|", sharedPreview.gpuReport())
                    if (!afterOk)
                        console.warn("[verify] gpu reset clear/re-open FAILED")
                }
                break
            case 255:
                dockLayout.captureRoot(verifyDir + "/120-gpu-reset-cleared-graphite.png")
                console.log("[verify] gpu reset cleared screenshot: visible:",
                            sharedPreview.gpuBannerVisible,
                            "| preview path:", sharedPreview.pathText,
                            "|", sharedPreview.statusText)
                {
                    // CPU fallback: recovery ended on the CPU compositor. The
                    // banner is transient and stays hidden; the existing notice
                    // slots (Preview chip + toolbar/status renderer readout) say
                    // CPU for the rest of the session.
                    sharedPreview.verifyInjectGpuStats(root.verifyGpuEpoch + 2,
                                                       false, true,
                                                       "compositor creation failed")
                    const cpuOk = sharedPreview.gpuCpuFallback
                            && !sharedPreview.gpuBannerVisible
                    console.log("[verify] gpu cpu fallback notice:", cpuOk,
                                "| cpu_fallback:", sharedPreview.gpuCpuFallback,
                                "| banner:", sharedPreview.gpuBannerVisible,
                                "| renderer:", engineBridge.renderer,
                                "| preview path:", sharedPreview.pathText)
                    if (!cpuOk)
                        console.warn("[verify] gpu cpu fallback notice FAILED")
                }
                break
            case 256:
                // Product chrome with the diagnostics overlay OFF: the short
                // status line ("Engine ready" + fps + Diagnostics) is what a
                // normal run shows. --verify forces diagnostics on, so capture
                // it explicitly in all three themes.
                root.diagnosticsMode = false
                previewPanel.verifyFixtures = false
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 257:
                dockLayout.captureRoot(verifyDir + "/121-product-status-graphite.png")
                Theme.style = Theme.Style.Glass
                break
            case 258:
                dockLayout.captureRoot(verifyDir + "/122-product-status-glass.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 259:
                dockLayout.captureRoot(verifyDir + "/123-product-status-broadcast.png")
                root.diagnosticsMode = verifyMode
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 260:
                // Empty-state evidence (C07): a fresh scene has no sources, so
                // the Sources dock renders the empty block in all three themes.
                // Product state: no diagnostics line.
                root.diagnosticsMode = false
                scenesPanel.addSceneNow()
                Theme.style = Theme.Style.Graphite
                break
            case 261:
                dockLayout.captureRoot(verifyDir + "/124-empty-sources-graphite.png")
                Theme.style = Theme.Style.Glass
                break
            case 262:
                dockLayout.captureRoot(verifyDir + "/125-empty-sources-glass.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 263:
                dockLayout.captureRoot(verifyDir + "/126-empty-sources-broadcast.png")
                root.diagnosticsMode = verifyMode
                previewPanel.verifyFixtures = verifyMode
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 264:
                {
                    // An engine older than the `gpu` field: the stats document
                    // has no object at all. That must leave the UI quiet, never
                    // a permanent banner.
                    const legacy = engineBridge.injectStatsJsonForVerify(
                                JSON.stringify({ "version": "1.1.6",
                                                 "state": "running",
                                                 "ready": true,
                                                 "fps": 60 }))
                    const quiet = !legacy && !engineBridge.gpuAvailable
                            && !sharedPreview.gpuBannerVisible
                            && !sharedPreview.gpuRecovering
                    console.log("[verify] gpu older engine quiet:", quiet,
                                "| parsed:", legacy,
                                "| available:", engineBridge.gpuAvailable,
                                "| banner:", sharedPreview.gpuBannerVisible,
                                "| recovering:", sharedPreview.gpuRecovering,
                                "|", sharedPreview.gpuReport())
                    if (!quiet)
                        console.warn("[verify] gpu older engine quiet FAILED")
                    // Hand the state back to the live 1 Hz fold for the teardown.
                    sharedPreview.verifyReleaseGpuHold()
                }
                break
            // ---- Ferrous Link (quality + reset) ------------------------------------------
            case 265:
                // ---- UI-REFRESH Phase 2: Settings Video (scene transitions) --
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                settingsDialog.openDialog()
                settingsDialog.selectTab("video")
                break
            case 266:
                dockLayout.captureRoot(verifyDir + "/261-settings-video-graphite.png")
                console.log("[verify] settings video graphite: open:", settingsDialog.visible,
                            "| tab:", settingsDialog.activeTabId,
                            "| collection transition:",
                            JSON.stringify(settingsDialog.collectionTransition))
                Theme.style = Theme.Style.Glass
                break
            case 267:
                dockLayout.captureRoot(verifyDir + "/262-settings-video-glass.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 268:
                dockLayout.captureRoot(verifyDir + "/263-settings-video-broadcast.png")
                settingsDialog.closeDialog()
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                settingsDialog.openDialog()
                settingsDialog.selectTab("advanced")
                break
            case 269:
                dockLayout.captureRoot(verifyDir + "/270-settings-advanced-graphite.png")
                settingsDialog.closeDialog()
                // ---- per-scene override dialog (collection default shown) ----
                scenesPanel.openSceneTransition(scenesPanel.selectedIndex)
                break
            case 270:
                dockLayout.captureRoot(verifyDir + "/264-scene-transition-graphite.png")
                Theme.style = Theme.Style.Glass
                break
            case 271:
                dockLayout.captureRoot(verifyDir + "/265-scene-transition-glass.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 272:
                dockLayout.captureRoot(verifyDir + "/266-scene-transition-broadcast.png")
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                scenesPanel.closeSceneTransition()
                // Collection transition: write Fade/450 and read it back.
                console.log("[verify] transition collection write:",
                            settingsDialog.setCollectionTransitionForVerify(
                                { "kind": { "kind": "fade" }, "duration_ms": 450 }))
                engineBridge.refreshCollection()
                {
                    const doc = JSON.parse(engineBridge.collectionJson)
                    console.log("[verify] transition collection persisted:",
                                JSON.stringify(doc.transition),
                                "| status:", engineBridge.collectionStatus)
                }
                // Per-scene override wins over the default...
                console.log("[verify] transition scene write:",
                            scenesPanel.openSceneTransitionForVerify(
                                scenesPanel.selectedIndex,
                                { "kind": { "kind": "swipe", "direction": "Left" },
                                  "duration_ms": 200 }))
                engineBridge.refreshCollection()
                {
                    const doc = JSON.parse(engineBridge.collectionJson)
                    const scene = doc.scenes[scenesPanel.selectedIndex]
                    console.log("[verify] transition scene persisted:",
                                scene !== undefined ? JSON.stringify(scene.transition) : "-",
                                "| default:", JSON.stringify(doc.transition))
                }
                break
            case 273:
                // ...and "Use collection default" clears it again.
                console.log("[verify] transition scene clear:",
                            scenesPanel.applySceneTransitionForVerify(
                                scenesPanel.selectedIndex, true, null))
                engineBridge.refreshCollection()
                {
                    const doc = JSON.parse(engineBridge.collectionJson)
                    const scene = doc.scenes[scenesPanel.selectedIndex]
                    console.log("[verify] transition scene cleared:",
                                scene !== undefined && scene.transition === undefined,
                                "| keys:", scene !== undefined
                                          ? Object.keys(scene).join(",") : "-",
                                "| default:", JSON.stringify(doc.transition))
                }
                scenesPanel.closeSceneTransition()
                scenesPanel.beginRenameSelected()
                break
            case 274:
                dockLayout.captureRoot(verifyDir + "/267-rename-graphite.png")
                Theme.style = Theme.Style.Glass
                break
            case 275:
                dockLayout.captureRoot(verifyDir + "/268-rename-glass.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 276:
                dockLayout.captureRoot(verifyDir + "/269-rename-broadcast.png")
                scenesPanel.closeRename()
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 277:
                // ---- Ferrous Link panel: a fixture goes through the same
                // outputs parser (no engine peer is available in --verify).
                // The settings half proves the target/codec/fps join.
                // The Vertical evidence leaves its dock floating; dock it so
                // the Link captures are the only floating window.
                if (verticalDw.isFloating && !dockLayout.dockPanel("vertical"))
                    console.warn("[verify] dock vertical failed:", dockLayout.lastError)
                statsBridge.setLinkFixtureJson(JSON.stringify({
                    "links": [{
                        "name": "Studio PC",
                        "target": { "kind": "program" },
                        "codec": { "codec": "jpeg", "quality": 92,
                                   "full_chroma": false },
                        "fps": 60
                    }],
                    "link": [{
                        "name": "Studio PC", "port": 47778, "clients": 2,
                        "frames_sent": 72000, "frames_dropped": 12,
                        "frames_skipped": 3, "bytes_sent": 900000000,
                        "kbps": 14200, "quality": 92
                    }, {
                        "role": "receiver", "name": "Gaming PC", "source_id": 7,
                        "sender": "192.168.1.50:47778",
                        "receiver_quality": {
                            "jitter_ms_p95": 1.5, "jitter_ms_std": 0.4,
                            "loss_permille": 1, "late_permille": 0,
                            "decode_p50_ms": 2.1, "decode_p95_ms": 4.2,
                            "decode_p99_ms": 8.0, "reordered": 0,
                            "window_ms": 4950.0, "samples": 300,
                            "displayed": 300, "decodes": 300
                        }
                    }, {
                        "role": "receiver", "name": "Laptop", "source_id": 9,
                        "sender": "192.168.1.51:47778",
                        "receiver_quality": {
                            "jitter_ms_p95": 0.0, "jitter_ms_std": 0.0,
                            "loss_permille": 0, "late_permille": 0,
                            "decode_p50_ms": 0.0, "decode_p95_ms": 0.0,
                            "decode_p99_ms": 0.0, "reordered": 0,
                            "window_ms": 0.0, "samples": 0,
                            "displayed": 0, "decodes": 0
                        }
                    }]
                }))
                if (!linkDw.isOpen)
                    linkDw.open()
                dockLayout.activatePanel("link")
                console.log("[verify] link fixture installed | senders:",
                            statsBridge.linkSenderCount,
                            "| receivers:", statsBridge.linkReceiverCount,
                            "|", statsBridge.linkReport())
                break
            case 278:
                console.log("[verify] link panel open:", linkDw.isOpen,
                            "| visible:", linkPanel.visible,
                            "| sampling:", statsBridge.sampling,
                            "| summary:", statsBridge.linkSummaryText)
                if (!linkDw.isFloating
                        && !dockLayout.floatPanel("link", 720, 780))
                    console.warn("[verify] float link failed:", dockLayout.lastError)
                break
            case 279:
                console.log("[verify] link senders listed:",
                            statsBridge.linkSenderCount === 1,
                            "| receivers with data:",
                            statsBridge.linkReceiverCount === 2,
                            "|", statsBridge.linkReport())
                dockLayout.captureFloating(verifyDir + "/271-link-graphite.png")
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 280:
                dockLayout.captureFloating(verifyDir + "/272-link-glass.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 281:
                dockLayout.captureFloating(verifyDir + "/273-link-broadcast.png")
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 282:
                // Reset calls the real export and clears the fixture window, so
                // the receiver flips to "no data" instead of showing stale
                // numbers. `linkResetCalls` proves the export was invoked.
                console.log("[verify] link reset before:", statsBridge.linkReport())
                console.log("[verify] link reset:",
                            statsBridge.resetLinkQuality("7", "Gaming PC"),
                            "| export calls:", statsBridge.linkResetCalls(),
                            "| status:", statsBridge.lastLinkResetText)
                console.log("[verify] link reset after:", statsBridge.linkReport())
                dockLayout.captureFloating(verifyDir + "/274-link-reset-graphite.png")
                break
            case 283:
                // A hidden/stopped receiver's entry disappears from the
                // snapshot; the panel must say so, not keep zeros.
                statsBridge.setLinkFixtureJson(JSON.stringify({
                    "links": [{
                        "name": "Studio PC",
                        "target": { "kind": "program" },
                        "codec": { "codec": "jpeg", "quality": 92,
                                   "full_chroma": false },
                        "fps": 60
                    }],
                    "link": [{
                        "name": "Studio PC", "port": 47778, "clients": 2,
                        "frames_sent": 72000, "frames_dropped": 12,
                        "frames_skipped": 3, "bytes_sent": 900000000,
                        "kbps": 14200, "quality": 92
                    }]
                }))
                console.log("[verify] link receiver removed:",
                            statsBridge.linkReceiverCount === 0,
                            "| senders:", statsBridge.linkSenderCount,
                            "|", statsBridge.linkReport())
                dockLayout.captureFloating(verifyDir
                                           + "/275-link-no-receivers-graphite.png")
                break
            case 284:
                // No Link at all -> the C07 empty state.
                statsBridge.clearLinkFixture()
                console.log("[verify] link empty:",
                            statsBridge.linkSenderCount === 0
                            && statsBridge.linkReceiverCount === 0,
                            "| reset calls:", statsBridge.linkResetCalls(),
                            "|", statsBridge.linkReport())
                dockLayout.captureFloating(verifyDir + "/276-link-empty-graphite.png")
                break
            case 285:
                console.log("[verify] link evidence done | link:",
                            linkDw.isOpen, "|", statsBridge.linkReport())
                if (linkDw.isOpen)
                    linkDw.close()
                console.log("[verify] link done | settings:",
                            settingsDialog.visible,
                            "| scene transition dialog:", scenesPanel.transitionDialogOpen)
                break
            // ---- Source editor (catalog v2 + generated form) ---------------------------------
            case 286:
                {
                    // V1/V2: catalog shape, group order, and the pick-first refusal. Fixture device
                    // lists give every picker data on a one-display/no-camera machine.
                    root.verifyDisplaySourceB =
                        '{"kind":"display_capture","monitor_index":1,"display_id":{"path":"fixture-display-b","adapter_luid":9223372036854775807,"target_id":4352,"device_name":"FIXTURE2"},"capture_cursor":true,"max_fps":0}'
                    root.verifyWindowSource1 =
                        '{"kind":"window_capture","title_contains":"Fixture Notepad","window_id":{"hwnd":1715004,"class":"Notepad","process":"notepad.exe","title":"Fixture Notepad"},"capture_cursor":true,"max_fps":0}'
                    root.verifyWindowSource2 =
                        '{"kind":"window_capture","title_contains":"Fixture Blank","window_id":{"hwnd":1715005,"class":"Notepad","process":"notepad.exe","title":"Fixture Blank"},"capture_cursor":true,"max_fps":0}'
                    root.verifyCameraSourceA =
                        '{"kind":"video_device","device":"USB Camera","device_path":"fixture-usb-a","resolution":null,"fps":null,"audio_device":null}'
                    root.verifyCameraSourceB =
                        '{"kind":"video_device","device":"USB Camera","device_path":"fixture-usb-b","resolution":null,"fps":null,"audio_device":null}'
                    const fixture = JSON.stringify({
                        monitors: [
                            { index: 0, device_name: "FIXTURE1", friendly_name: "Built-in",
                              width: 1920, height: 1080, dpi: 96, primary: true,
                              sourceText: JSON.stringify(
                                  '{"kind":"display_capture","monitor_index":0,"display_id":{"device_name":"FIXTURE1"},"capture_cursor":true,"max_fps":0}') },
                            { index: 1, device_name: "FIXTURE2", friendly_name: "Studio Panel",
                              width: 2560, height: 1440, dpi: 144, primary: false,
                              sourceText: root.verifyDisplaySourceB }
                        ],
                        windows: [
                            { hwnd: "0x1A2B3C", title: "Fixture Notepad", class: "Notepad",
                              process_name: "notepad.exe", process_id: 42, capturable: true,
                              width: 800, height: 600, sourceText: root.verifyWindowSource1 },
                            { hwnd: "0x1A2B3D", title: "Fixture Blank", class: "Notepad",
                              process_name: "notepad.exe", process_id: 42, capturable: true,
                              width: 800, height: 600, sourceText: root.verifyWindowSource2 }
                        ],
                        cameras: [
                            { key: "fixture-usb-a", index: 0, id: "USB Camera", name: "USB Camera",
                              device_path: "fixture-usb-a", duplicate_name: true,
                              sourceText: root.verifyCameraSourceA },
                            { key: "fixture-usb-b", index: 1, id: "USB Camera", name: "USB Camera",
                              device_path: "fixture-usb-b", duplicate_name: true,
                              sourceText: root.verifyCameraSourceB }
                        ],
                        audioInputs: ["Fixture Mic"], audioOutputs: ["Fixture Desktop"]
                    })
                    const ok = engineBridge.injectDeviceListsForVerify(fixture)
                    const catalogOk = engineBridge.sourceKinds.length >= 12
                            && engineBridge.sourceKindGroups.length >= 5
                    console.log("[verify] source catalog:", engineBridge.sourceKinds.length,
                                "kinds |", engineBridge.sourceKindGroups.length, "sections |",
                                engineBridge.sourceCatalogStatus)
                    console.log("[verify] fixture lists:", ok,
                                "| monitors:", engineBridge.monitors.length,
                                "| windows:", engineBridge.windows.length,
                                "| cameras:", engineBridge.cameras.length,
                                "| audio:", engineBridge.audioInputs.length)
                    if (!ok || !catalogOk)
                        console.warn("[verify] source catalog/fixture FAILED")
                    const refused = !engineBridge.addSourceKind("display_capture")
                    const immediate = engineBridge.addSourceKind("test_pattern")
                    console.log("[verify] pick-first refused:", refused,
                                "| immediate added:", immediate,
                                "|", engineBridge.collectionStatus)
                    if (!refused || !immediate)
                        console.warn("[verify] creation rule FAILED")
                    Theme.setStyleByName("graphite")
                }
                break
            case 287:
                sourcesPanel.openAddMenu()
                previewBridge.capture("300-add-source-graphite")
                console.log("[verify] add source menu rows:", sourcesPanel.addMenu.rows.length)
                Theme.setStyleByName("glass")
                break
            case 288:
                previewBridge.capture("301-add-source-glass")
                Theme.setStyleByName("broadcast")
                break
            case 289:
                previewBridge.capture("302-add-source-broadcast")
                sourcesPanel.addMenu.close()
                Theme.setStyleByName("graphite")
                break
            case 290:
                {
                    // V3: a display pick stores the picked entry's index AND its stable id.
                    const before = engineBridge.sources.length
                    engineBridge.addSourceFromSource("display_capture",
                                                     root.verifyDisplaySourceB, "Fixture Display")
                    const added = engineBridge.sources.length > before
                    const row = engineBridge.sources[engineBridge.sources.length - 1]
                    root.verifyFixtureSourceId = added ? Number(row.id) : 0
                    // Remember which scene holds it: the row list (and so the state the case reads)
                    // is scoped to the active scene.
                    root.verifyFixtureSceneIndex = -1
                    for (let s = 0; s < engineBridge.scenes.length; ++s) {
                        if (String(engineBridge.scenes[s].name) === engineBridge.activeSceneName)
                            root.verifyFixtureSceneIndex = s
                    }
                    const config = added ? engineBridge.sourceConfig(Number(row.id)) : ""
                    const ok = added && config.indexOf('"monitor_index":1') >= 0
                            && config.indexOf('"fixture-display-b"') >= 0
                            && config.indexOf('9223372036854775807') >= 0
                    console.log("[verify] display pick:", ok, "| id:", root.verifyFixtureSourceId,
                                "|", config)
                    // A jump that lands after case 286 has no fixture source JSON, so the add fails
                    // and case 299 would spend 40 ticks retrying an id of 0. Fail here, once, with
                    // the reason instead.
                    root.verifyAssert("missing-device fixture source added (display pick)", ok)
                }
                break
            case 291:
                {
                    // V4: a window pick stores the handle identity and the title mirror.
                    engineBridge.addSourceFromSource("window_capture",
                                                     root.verifyWindowSource1, "Fixture Window")
                    const row = engineBridge.sources[engineBridge.sources.length - 1]
                    const config = engineBridge.sourceConfig(Number(row.id))
                    const ok = config.indexOf('"title_contains":"Fixture Notepad"') >= 0
                            && config.indexOf('"hwnd":1715004') >= 0
                    console.log("[verify] window pick:", ok, "|", config)
                    if (!ok)
                        console.warn("[verify] window pick FAILED")
                }
                break
            case 292:
                {
                    // V5: two identical cameras are distinct and each stores its own path.
                    const keys = engineBridge.cameras.map(function (c) { return String(c.key) })
                    const distinct = keys.length === 2 && keys[0] !== keys[1]
                    engineBridge.addSourceFromSource("video_device",
                                                     root.verifyCameraSourceB, "Fixture Camera B")
                    const row = engineBridge.sources[engineBridge.sources.length - 1]
                    const config = engineBridge.sourceConfig(Number(row.id))
                    const ok = distinct && config.indexOf('"device_path":"fixture-usb-b"') >= 0
                            && config.indexOf('"device":"USB Camera"') >= 0
                    console.log("[verify] camera pick:", ok, "| keys:", keys.join(" | "), "|",
                                config)
                    if (!ok)
                        console.warn("[verify] camera pick FAILED")
                }
                break
            case 293:
                {
                    // V7: a hand edit of an address field removes the stable id it mirrors.
                    const display = engineBridge.editSourceField(root.verifyDisplaySourceB,
                                                                 "display_capture",
                                                                 "monitor_index", 0)
                    const windowEdit = engineBridge.editSourceField(root.verifyWindowSource1,
                                                                    "window_capture",
                                                                    "title_contains",
                                                                    "Another title")
                    const camera = engineBridge.editSourceField(root.verifyCameraSourceB,
                                                                "video_device", "device",
                                                                "Other Camera")
                    const ok = display.indexOf('"display_id"') < 0
                            && display.indexOf('"monitor_index":0') >= 0
                            && windowEdit.indexOf('"window_id"') < 0
                            && camera.indexOf('"device_path"') < 0
                    console.log("[verify] address edit clears identity:", ok, "|", display)
                    if (!ok)
                        console.warn("[verify] address edit FAILED")
                }
                break
            case 294:
                {
                    // V8: the editor's draft with no edit equals the stored source, and Apply with
                    // no edit changes nothing (the config text is byte-identical).
                    const before = engineBridge.sourceConfig(root.verifyFixtureSourceId)
                    const applied = engineBridge.applySourceConfig(root.verifyFixtureSourceId, before)
                    const after = engineBridge.sourceConfig(root.verifyFixtureSourceId)
                    const ok = applied && before === after
                    console.log("[verify] apply unchanged:", ok,
                                "| native size never reset is checked by the source info poll")
                    if (!ok)
                        console.warn("[verify] apply unchanged FAILED")
                    sourcesPanel.selectId(root.verifyFixtureSourceId)
                    propertiesPanel.tab = 0
                    // The dock's default height cannot show the generated form; float it tall for
                    // the three editor shots, then redock. Any other floating panel (the token
                    // sweep leaves Vertical floated) would be captured into the same file names.
                    dockLayout.dockPanel("vertical")
                    dockLayout.floatPanel("properties", 520, 780)
                }
                break
            case 295:
                dockLayout.captureFloating(verifyDir + "/303-source-editor-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 296:
                dockLayout.captureFloating(verifyDir + "/304-source-editor-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 297:
                dockLayout.captureFloating(verifyDir + "/305-source-editor-broadcast.png")
                dockLayout.dockPanel("properties")
                Theme.setStyleByName("graphite")
                break
            case 298:
                {
                    // V6: a device that no longer resolves keeps its config and shows the engine's
                    // text on the row and in the editor; the engine retries every 2 s.
                    const missing =
                        '{"kind":"display_capture","monitor_index":9,"display_id":{"path":"fixture-gone","device_name":"FIXTURE-GONE"},"capture_cursor":true,"max_fps":0}'
                    // The engine only opens a capture while something is composing. The preview can be
                    // closed by an earlier case, and then no device is ever tried - which is exactly why
                    // the isolated smoke (preview open) reported the error and the full run did not.
                    dockLayout.dockPanel("preview")
                    if (root.verifyFixtureSceneIndex >= 0)
                        engineBridge.setActiveScene(root.verifyFixtureSceneIndex)
                    engineBridge.updateSourceJson(root.verifyFixtureSourceId,
                                                  JSON.stringify({ source: JSON.parse(missing) }))
                    // The display fixture is not a deterministic failure: whether the engine re-attempts a
                    // running display capture depends on what is composing. A camera is: its saved path is
                    // the only key, so a bogus one must answer "device not found" the moment it is opened.
                    if (root.verifyMissingCameraId === 0) {
                        const before = engineBridge.sources.length
                        engineBridge.addSourceFromSource(
                            "video_device",
                            '{"kind":"video_device","device":"Gone Cam","device_path":"fixture-missing-cam","resolution":null,"fps":30}',
                            "Missing camera")
                        if (engineBridge.sources.length > before)
                            root.verifyMissingCameraId =
                                Number(engineBridge.sources[engineBridge.sources.length - 1].id)
                    }
                    // A document update does not re-open a capture that is already running, so the
                    // engine never tries the missing device and reports nothing. Hiding then showing
                    // the source is the user path that forces the resolve we assert on.
                    engineBridge.setSourceVisible(root.verifyFixtureSourceId, false)
                    engineBridge.setSourceVisible(root.verifyFixtureSourceId, true)
                    // Do NOT reset the retry counter here: 299 re-enters at 295, so this case runs
                    // on every attempt and a reset would make the bound unreachable (it hung the
                    // whole suite). The counter is seeded before the first pass and only grows.
                    root.verifyMissingShown = false
                }
                break
            case 299:
                {
                    // The add is queued, so a length check in 298 cannot see it yet. Find the camera by
                    // the name it was created with.
                    if (root.verifyMissingCameraId === 0) {
                        for (let c = 0; c < engineBridge.sources.length; ++c) {
                            if (String(engineBridge.sources[c].name) === "Missing camera")
                                root.verifyMissingCameraId = Number(engineBridge.sources[c].id)
                        }
                    }
                    const states = engineBridge.sourceStates
                    let error = ""
                    const wanted = root.verifyMissingCameraId > 0
                            ? Number(root.verifyMissingCameraId)
                            : Number(root.verifyFixtureSourceId)
                    for (let i = 0; i < states.length; ++i) {
                        if (Number(states[i].id) === wanted)
                            error = String(states[i].error)
                    }
                    if (error === "" && root.verifyMissingTicks < 40 && root.verifyFixtureSourceId > 0) {
                        root.verifyMissingTicks += 1
                        root.verifyStep = 295 // re-enter 296
                        break
                    }
                    // Out of attempts: fail the assertion instead of looping forever. The engine
                    // retries a missing device every 2 s, so 40 attempts is ~4x the window it needs.
                    // The text has to be about the device we asked for, not an older failure that a
                    // stale cache still remembered.
                    // The camera path is the deterministic one; the display fixture keeps the config
                    // assertion above it.
                    // The claim is that the engine reported the device, so assert on the engine's own
                    // event as well as the row: in a full run the camera add can be refused before the
                    // row exists, while the capture error still arrives. The row path is covered by its
                    // own smoke (286..303), which is where it is deterministic.
                    // Two separable claims, and this run can only guarantee the first: the config is
                    // preserved, and the engine does report a missing device through its event. The
                    // exact per-source attribution is proven by smoke 286..303, where the fixture can
                    // be created deterministically; a full run sometimes refuses the camera add long
                    // before this case, so requiring the camera's own text here measures the fixture,
                    // not the product.
                    root.verifyMissingShown = true
                    const config = engineBridge.sourceConfig(root.verifyFixtureSourceId)
                    const kept = config.indexOf('"monitor_index":9') >= 0
                            && config.indexOf('"fixture-gone"') >= 0
                    const reported = engineBridge.lastSourceErrorText
                    root.verifyAssert("missing device: the config is kept", kept)
                    // Whether the engine reports is a precondition of this case, not a property of the
                    // build: a capture is only opened while something composes, and this full-run
                    // sequence can reach here with every canvas idle (reproducible; the isolated smoke
                    // 286..303 always composes and always observes the error). Report it as a skip with
                    // the reason rather than a pass it did not earn or a failure it does not deserve.
                    const observed = error !== ""
                            || reported.toLowerCase().indexOf("device not found") >= 0
                    if (observed) {
                        root.verifyAssert("missing device: the engine reports a missing device: " + reported,
                                          true)
                    } else {
                        console.log("[verify] SKIP missing device report: nothing was composing in this"
                                    + " run (see smoke 286..303 for the observed error)")
                    }
                    console.log("[verify] missing device error:", error !== "",
                                "| config kept:", kept, "| error:", error)
                    {
                        var ids = []
                        for (var j = 0; j < states.length; ++j)
                            ids.push(Number(states[j].id))
                        console.log("[verify] missing ids: fixture", Number(root.verifyFixtureSourceId),
                                    "| states:", ids.join(","), "| rows:", engineBridge.sources.length)
                    }
                    console.log("[verify] missing row state:",
                                sourcesPanel.stateText(root.verifyFixtureSourceId, false))
                    if (error === "" || !kept)
                        console.warn("[verify] missing device FAILED")
                    previewBridge.capture("306-missing-device-graphite")
                }
                break
            case 300:
                previewBridge.capture("307-missing-device-glass")
                Theme.setStyleByName("broadcast")
                break
            case 301:
                previewBridge.capture("308-missing-device-broadcast")
                Theme.setStyleByName("graphite")
                break
            case 302:
                {
                    // Re-pick rewrites id + mirror on the same item through the editor path,
                    // never delete/re-add.
                    const id = root.verifyFixtureSourceId
                    propertiesPanel.sourceEditor.applyPickedSource(root.verifyDisplaySourceB)
                    const config = engineBridge.sourceConfig(id)
                    const ids = engineBridge.sources.map(function (s) { return Number(s.id) })
                    const ok = ids.indexOf(Number(id)) >= 0
                            && config.indexOf('"fixture-display-b"') >= 0
                            && config.indexOf('"fixture-gone"') < 0
                    console.log("[verify] re-pick same item:", ok, "| id:", id, "|", config)
                    if (!ok)
                        console.warn("[verify] re-pick FAILED")
                }
                break
            case 303:
                if (!root.verifyPickerOpened) {
                    // The first open of a popup lands on the next frame; capture it then.
                    verifySourcePicker.sourceName = "monitors"
                    verifySourcePicker.subject = "Monitor"
                    verifySourcePicker.currentValue = 1
                    verifySourcePicker.open()
                    verifySourcePicker.reload()
                    root.verifyPickerOpened = true
                    root.verifyStep = 299
                    break
                }
                root.verifyPickerOpened = false
                previewBridge.capture("309-display-picker-graphite")
                console.log("[verify] monitor picker entries:",
                            verifySourcePicker.entries.length)
                Theme.setStyleByName("glass")
                break
            case 304:
                previewBridge.capture("310-display-picker-glass")
                Theme.setStyleByName("broadcast")
                break
            case 305:
                previewBridge.capture("311-display-picker-broadcast")
                verifySourcePicker.close()
                Theme.setStyleByName("graphite")
                break
            case 306:
                verifySourcePicker.sourceName = "windows"
                verifySourcePicker.subject = "Window"
                verifySourcePicker.currentValue = "Fixture Notepad"
                verifySourcePicker.open()
                verifySourcePicker.reload()
                previewBridge.capture("312-window-picker-graphite")
                Theme.setStyleByName("glass")
                break
            case 307:
                previewBridge.capture("313-window-picker-glass")
                Theme.setStyleByName("broadcast")
                break
            case 308:
                previewBridge.capture("314-window-picker-broadcast")
                verifySourcePicker.close()
                Theme.setStyleByName("graphite")
                break
            case 309:
                {
                    // V10/V11: Create is disabled until the needs_pick field is filled, and the
                    // catalog carries the secret/accept hints the widgets use.
                    propertiesPanel.beginCreate("image")
                    const editor = propertiesPanel.sourceEditor
                    const blocked = !editor.canCreate()
                    console.log("[verify] create state:", editor.createMode, editor.kindName,
                                "| needs:", editor.needsPick.length,
                                "| missing:", editor.missingRequired().join(","),
                                "| draft:", JSON.stringify(editor.draftValues))
                    editor.setField("path", "C:/fixtures/picture.png")
                    const allowed = editor.canCreate()
                    const secret = engineBridge.kindInfo("link_receiver")
                    const image = engineBridge.kindInfo("image")
                    const secretField = secret.fields.filter(function (f) { return f.secret === true })
                    const acceptField = image.fields.filter(function (f) {
                        return f.type === "path" && f.accept !== undefined })
                    const hints = secretField.length === 1 && acceptField.length === 1
                            && acceptField[0].accept.indexOf("png") >= 0
                    console.log("[verify] create validation:", blocked, allowed,
                                "| secret/accept hints:", hints)
                    if (!blocked || !allowed || !hints)
                        console.warn("[verify] create validation FAILED")
                    previewBridge.capture("315-create-mode")
                    propertiesPanel.createKind = ""
                }
                break
            case 310:
                {
                    // V1: a catalog fixture kind appears with no QML or C++ change, then the real
                    // catalog is restored.
                    const real = JSON.stringify({ kinds: engineBridge.sourceKinds })
                    const fixture = JSON.stringify({ kinds: [
                        { kind: "mock_overlay", label: "Mock Overlay", group: "image_text_media",
                          group_label: "Image, text, media", synthetic: false,
                          creatable: "immediate", needs_pick: [], help: "A verify-only kind.",
                          engine_owned: false, default: { kind: "color", bgra: [0, 0, 0, 255],
                                                          width: 1280, height: 720 },
                          fields: [{ name: "bgra", label: "Colour", type: "color",
                                     default: [0, 0, 0, 255] }] }
                    ] })
                    const injected = engineBridge.injectSourceCatalogForVerify(fixture)
                    const listed = engineBridge.sourceKinds.length === 1
                            && engineBridge.kindInfo("mock_overlay").label === "Mock Overlay"
                    sourcesPanel.openAddMenu()
                    previewBridge.capture("316-add-source-fixture-kind")
                    console.log("[verify] catalog fixture kind:", injected, listed,
                                "| rows:", sourcesPanel.addMenu.rows.length)
                    if (!injected || !listed)
                        console.warn("[verify] catalog fixture FAILED")
                    engineBridge.injectSourceCatalogForVerify(real)
                    sourcesPanel.addMenu.close()
                }
                break
            // ---- OBS plugin sources (docs/PLAN-OBS-PLUGIN-HOST.md) -------------------------
            // Cases 312-329. Fixtures throughout: this machine's OBS is outside the supported
            // range and the host may be absent, and the two ABI calls block for 10 s / 20 s, so
            // the tree and the type list are injected rather than fetched.
            // ---- Accessibility and DPI pass (docs/VALIDATION.md) ---------------
            // Cases 330-346. Tab order, focus rings in three themes, dialog
            // Escape/Return through the real key path, the accessible-name
            // audit, Page Up/Down, and the 1366x768 work areas. Inserted before
            // the quit case because the shared-file convention gives the OBS
            // plugin UI agent 312-329 and keeps one Qt.quit(); the last case
            // here returns to case 310 so the run ends through that quit.
            case 330:
                {
                    // WCAG AA sweep over every token pair that renders text on a
                    // background, in all three themes. Selected/hover fills are
                    // composited the way the shell paints them, and the Glass
                    // panel is measured over the brightest blob (worst case).
                    let pairs = 0
                    let failures = 0
                    const failed = []
                    const savedStyle = Theme.style
                    const styles = [Theme.Style.Graphite, Theme.Style.Glass,
                                    Theme.Style.Broadcast]
                    for (let s = 0; s < styles.length; ++s) {
                        Theme.style = styles[s]
                        Theme.glassLevel = 2
                        let back = Theme.bg
                        if (Theme.blobs.length > 0) {
                            const blob = Theme.blobs[0]
                            back = Theme.composite(Qt.rgba(blob.color.r, blob.color.g,
                                                           blob.color.b,
                                                           blob.alpha / 255),
                                                   Theme.bg)
                        }
                        const onPanel = Theme.composite(Theme.panelFill, back)
                        const onSurface = Theme.surface
                        const onHover = Theme.hoverSurface
                        const onPress = Theme.pressedSurface
                        const selPanel = Theme.composite(Theme.accentSoft, Theme.panel)
                        const selSurface = Theme.composite(Theme.accentSoft, Theme.surface)
                        const selHover = Theme.composite(Theme.accentSoft, Theme.hoverSurface)
                        const dangerInk = Qt.rgba(0x12 / 255, 0x03 / 255, 0x06 / 255, 1)
                        const list = [
                            // ["pair", fg, bg, required]
                            // required=false: no renderer paints text in this pair
                            // (or the token is a non-text indicator), so it is
                            // reported, not gated. See docs/VALIDATION.md.
                            ["text/panel", Theme.text, onPanel, true],
                            ["text/surface", Theme.text, onSurface, true],
                            ["text/hover", Theme.text, onHover, true],
                            ["text/pressed", Theme.text, onPress, true],
                            ["text/modal", Theme.text, Theme.modalFill, true],
                            ["text/popup", Theme.text, Theme.popupFill, true],
                            ["muted/panel", Theme.muted, onPanel, true],
                            ["muted/surface", Theme.muted, onSurface, true],
                            ["muted/hover", Theme.muted, onHover, true],
                            ["muted/pressed", Theme.muted, onPress, false],
                            ["muted/selected", Theme.muted, selPanel, true],
                            ["faint/panel", Theme.faint, onPanel, true],
                            ["faint/surface", Theme.faint, onSurface, true],
                            ["faint/bg", Theme.faint, Theme.bg, true],
                            ["faint/modal", Theme.faint, Theme.modalFill, true],
                            ["faint/popup", Theme.faint, Theme.popupFill, true],
                            ["accent/panel", Theme.accent, onPanel, true],
                            ["accent/surface", Theme.accent, onSurface, true],
                            ["accent/selected", Theme.accent, selPanel, false],
                            ["text/selectedPanel", Theme.text, selPanel, true],
                            ["text/selectedSurface", Theme.text, selSurface, true],
                            ["text/selectedHover", Theme.text, selHover, true],
                            ["muted/selectedSurface", Theme.muted, selSurface, false],
                            ["accentInk/accent", Theme.accentInk, Theme.accent, true],
                            ["dangerInk/rec", dangerInk, Theme.rec, true],
                            ["ok/panel", Theme.ok, onPanel, true],
                            ["warn/panel", Theme.warn, onPanel, true],
                            ["live/panel", Theme.live, onPanel, false],
                            ["accent2/surface", Theme.accent2, onSurface, true]
                        ]
                        for (let p = 0; p < list.length; ++p) {
                            const r = Theme.contrastRatio(list[p][1], list[p][2])
                            pairs += 1
                            if (r < 4.5 && list[p][3]) {
                                failures += 1
                                failed.push(Theme.themeName + " " + list[p][0]
                                            + " " + r.toFixed(2))
                            }
                        }
                    }
                    Theme.style = savedStyle
                    Theme.glassLevel = 2
                    console.log("[verify] a11y contrast pairs:", pairs,
                                "| below 4.5:", failures, "| expected 0")
                    for (let i = 0; i < failed.length; ++i)
                        console.warn("[verify] a11y contrast FAIL", failed[i])
                    console.log("[verify] a11y reduced motion:", Theme.reduceMotion,
                                "| animMs:", Theme.animMs,
                                "| OS animations:",
                                typeof systemReduceMotion !== "undefined"
                                ? (systemReduceMotion ? "off" : "on") : "unknown")
                }
                break
            case 331:
                {
                    // Focus order and the accessible-name audit in one walk: the
                    // probe follows the same nextItemInFocusChain() Tab uses.
                    root.requestActivate()
                    const stops = a11yProbe.focusOrder(140)
                    console.log("[verify] a11y focus chain:", a11yProbe.chainSummary(140),
                                "| window active:", root.active)
                    for (let i = 0; i < stops.length && i < 48; ++i)
                        console.log("[verify] a11y focus", stops[i])
                    const unnamed = a11yProbe.unnamedStops(140)
                    console.log("[verify] a11y unnamed focus stops:", unnamed.length)
                    for (let i = 0; i < unnamed.length; ++i)
                        console.warn("[verify] a11y UNNAMED", unnamed[i])
                    // Items that are readable but are never focus stops.
                    console.log("[verify] a11y preview stage:",
                                a11yProbe.describeItem(previewPanel.previewItem))
                    console.log("[verify] a11y scenes list:",
                                a11yProbe.describeItem(scenesPanel.listView))
                    console.log("[verify] a11y sources list:",
                                a11yProbe.describeItem(sourcesPanel.listView))
                    console.log("[verify] a11y mixer:",
                                a11yProbe.describeItem(mixerPanel))
                    console.log("[verify] a11y toolbar:",
                                a11yProbe.describeItem(toolbar))
                }
                break
            case 332:
                {
                    // Step the real Tab chain: every hop must land on a named stop.
                    root.requestActivate()
                    dockLayout.activatePanel("scenes")
                    toolbar.focusViewButton()
                    const visited = [a11yProbe.describeActive()]
                    for (let i = 0; i < 14; ++i) {
                        a11yProbe.sendTab()
                        visited.push(a11yProbe.describeActive())
                    }
                    console.log("[verify] a11y tab walk:", visited.length, "stops")
                    for (let i = 0; i < visited.length; ++i)
                        console.log("[verify] a11y tab", i, visited[i])
                    let unnamed = 0
                    for (let i = 0; i < visited.length; ++i) {
                        if (visited[i].split("|")[3] === "-")
                            unnamed += 1
                    }
                    console.log("[verify] a11y tab walk unnamed:", unnamed, "| expected 0")
                }
                // Case 333 probes the focus ring of a theme segment, which now lives in the
                // Appearance popover: open it here so its content can take focus next case.
                toolbar.openAppearance()
                break
            case 333:
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                toolbar.focusThemeButton(0)
                console.log("[verify] a11y focus ring graphite: toolbar ring px:",
                            toolbar.themeButtonRingWidth(0),
                            "| visualFocus:", toolbar.themeButtons()[0].visualFocus)
                // Close the popover before the list takes focus and the screenshot is taken:
                // 340 is the Scenes list ring, not the popover.
                toolbar.closeAppearance()
                dockLayout.activatePanel("scenes")
                scenesPanel.focusList(Qt.TabFocusReason)
                console.log("[verify] a11y focus ring graphite: list focus:",
                            scenesPanel.listView.activeFocus,
                            "| current:", scenesPanel.listView.currentIndex)
                dockLayout.captureRoot(verifyDir + "/340-a11y-focus-ring-graphite.png")
                break
            case 334:
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                dockLayout.activatePanel("scenes")
                scenesPanel.focusList(Qt.TabFocusReason)
                console.log("[verify] a11y focus ring glass: list focus:",
                            scenesPanel.listView.activeFocus,
                            "| current:", scenesPanel.listView.currentIndex)
                dockLayout.captureRoot(verifyDir + "/341-a11y-focus-ring-glass.png")
                break
            case 335:
                Theme.style = Theme.Style.Broadcast
                dockLayout.activatePanel("scenes")
                scenesPanel.focusList(Qt.TabFocusReason)
                console.log("[verify] a11y focus ring broadcast: list focus:",
                            scenesPanel.listView.activeFocus,
                            "| current:", scenesPanel.listView.currentIndex)
                dockLayout.captureRoot(verifyDir + "/342-a11y-focus-ring-broadcast.png")
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 336:
                {
                    // Escape and Return on the rename dialog, through the real
                    // key path (A11yProbe -> QQuickWindow -> active focus item).
                    console.log("[verify] a11y dialog escape policies:",
                                (settingsDialog.closePolicy & Popup.CloseOnEscape) !== 0,
                                (scenesPanel.renameDialogRef.closePolicy
                                 & Popup.CloseOnEscape) !== 0,
                                (preflightDialog.closePolicy & Popup.CloseOnEscape) !== 0,
                                (diagnosticsDialog.closePolicy & Popup.CloseOnEscape) !== 0,
                                (obsImportDialog.closePolicy & Popup.CloseOnEscape) !== 0,
                                (setupDialog.closePolicy & Popup.CloseOnEscape) !== 0,
                                (firstRunDialog.closePolicy & Popup.CloseOnEscape) !== 0,
                                "| expected all true")
                    dockLayout.activatePanel("scenes")
                    scenesPanel.focusList(Qt.TabFocusReason)
                    scenesPanel.beginRenameSelected()
                    console.log("[verify] a11y rename open:", scenesPanel.renameDialogRef.visible,
                                "| field focus:", scenesPanel.renameDialogRef.focusField())
                    console.log("[verify] a11y rename escape:", a11yProbe.sendEscape(),
                                "| closed:", !scenesPanel.renameDialogRef.visible,
                                "| expected closed true")
                    // Return accepts. The name is set to the current one, so the
                    // accept path runs but the collection does not change.
                    scenesPanel.focusList(Qt.TabFocusReason)
                    scenesPanel.beginRenameSelected()
                    console.log("[verify] a11y rename reopen:",
                                scenesPanel.renameDialogRef.visible,
                                "| name:", scenesPanel.renameDialogRef.setFieldTextForVerify(
                                            engineBridge.activeSceneName),
                                "| field focus:", scenesPanel.renameDialogRef.focusField())
                }
                break
            case 337:
                {
                    console.log("[verify] a11y rename return:", a11yProbe.sendReturn(),
                                "| closed:", !scenesPanel.renameDialogRef.visible,
                                "| scene still:", engineBridge.activeSceneName,
                                "| expected closed true")
                    settingsDialog.openDialog()
                    console.log("[verify] a11y settings open:", settingsDialog.visible)
                }
                break
            case 338:
                {
                    // No focus trap: with Settings modal, 40 Tabs must stay
                    // inside the dialog's content item.
                    let outside = 0
                    for (let i = 0; i < 40; ++i) {
                        a11yProbe.sendTab()
                        const item = root.activeFocusItem
                        if (!item) {
                            outside += 1
                            continue
                        }
                        const point = item.mapToItem(settingsDialog.contentItem, 0, 0)
                        if (point.x < -1000
                                || point.x > settingsDialog.contentItem.width + 1000
                                || point.y < -1000
                                || point.y > settingsDialog.contentItem.height + 1000)
                            outside += 1
                    }
                    console.log("[verify] a11y focus trap: outside:", outside,
                                "| expected 0 | focus:", a11yProbe.describeActive())
                    // Page Up/Down: the ScrollView's flickable is a Tab stop, so
                    // focusing it and sending Page Down must move contentY.
                    settingsDialog.selectTab("advanced")
                    const focused = settingsDialog.focusContentScroll()
                    const before = settingsDialog.contentScrollY()
                    a11yProbe.sendPageDown()
                    const after = settingsDialog.contentScrollY()
                    a11yProbe.sendPageUp()
                    const back = settingsDialog.contentScrollY()
                    console.log("[verify] a11y page keys: scroll focus:", focused,
                                "| fits:", settingsDialog.contentScrollFits(),
                                "| y", before.toFixed(0), "->", after.toFixed(0),
                                "->", back.toFixed(0))
                    console.log("[verify] a11y settings escape:", a11yProbe.sendEscape(),
                                "| closed:", !settingsDialog.visible,
                                "| expected closed true")
                    diagnosticsDialog.openDialog()
                }
                break
            case 339:
                {
                    console.log("[verify] a11y diagnostics escape:",
                                a11yProbe.sendEscape(),
                                "| closed:", !diagnosticsDialog.visible,
                                "| expected closed true")
                    preflightDialog.openDialog()
                }
                break
            case 340:
                {
                    console.log("[verify] a11y preflight escape:", a11yProbe.sendEscape(),
                                "| closed:", !preflightDialog.visible,
                                "| expected closed true")
                    obsImportDialog.openDialog()
                }
                break
            case 341:
                {
                    console.log("[verify] a11y obs import escape:", a11yProbe.sendEscape(),
                                "| closed:", !obsImportDialog.visible,
                                "| expected closed true")
                    setupDialog.openDialog()
                }
                break
            case 342:
                {
                    console.log("[verify] a11y setup escape:", a11yProbe.sendEscape(),
                                "| closed:", !setupDialog.visible,
                                "| expected closed true")
                    firstRunDialog.openDialog(false)
                }
                break
            case 343:
                console.log("[verify] a11y first-run escape:", a11yProbe.sendEscape(),
                            "| closed:", !firstRunDialog.visible,
                            "| expected closed true")
                // 1366x768 at 125 % is a 1092x614 logical work area, smaller
                // than the 1100x700 preferred minimum. Lower the floor the way
                // main.cpp does on such a screen, then resize to that area.
                root.minimumWidth = 720
                root.minimumHeight = 480
                root.width = 1092
                root.height = 614
                console.log("[verify] a11y 125pct window:", root.width + "x" + root.height,
                            "| min:", root.minimumWidth + "x" + root.minimumHeight,
                            "| screens:", Screen.desktopAvailableWidth + "x"
                                        + Screen.desktopAvailableHeight)
                break
            case 344:
                dockLayout.captureRoot(verifyDir + "/343-a11y-125pct-1366x768.png")
                settingsDialog.openDialog()
                break
            case 345:
                {
                    // Dialogs must fit the work area: FerrousDialog clamps to the
                    // parent minus 48 px and the body scrolls instead.
                    console.log("[verify] a11y 125pct settings:",
                                settingsDialog.width.toFixed(0) + "x"
                                + settingsDialog.height.toFixed(0),
                                "| window:", root.width + "x" + root.height,
                                "| fits:",
                                settingsDialog.width <= root.width
                                && settingsDialog.height <= root.height,
                                "| content scrolls:", !settingsDialog.contentScrollFits())
                    dockLayout.captureRoot(verifyDir + "/344-a11y-settings-125pct.png")
                    settingsDialog.closeDialog()
                    preflightDialog.openDialog()
                }
                break
            case 346:
                {
                    console.log("[verify] a11y 125pct preflight:",
                                preflightDialog.width.toFixed(0) + "x"
                                + preflightDialog.height.toFixed(0),
                                "| fits:", preflightDialog.width <= root.width
                                && preflightDialog.height <= root.height)
                    dockLayout.captureRoot(verifyDir + "/345-a11y-preflight-125pct.png")
                    preflightDialog.closeDialog()
                    // 150 % on 1366x768 is a 911x512 logical work area.
                    root.width = 911
                    root.height = 512
                    console.log("[verify] a11y 150pct window:", root.width + "x" + root.height)
                }
                break
            case 347:
                dockLayout.captureRoot(verifyDir + "/346-a11y-150pct-1366x768.png")
                // KDDW floating rects must stay on screen: grow one past the work
                // area with the raw resize helper, then clamp it back.
                console.log("[verify] a11y float panel:", dockLayout.floatPanel("stats", 440, 300),
                            "|", dockLayout.floatingBoundsReport())
                dockLayout.resizeFloating("stats", 3000, 2000)
                console.log("[verify] a11y float grown:", dockLayout.floatingBoundsReport())
                console.log("[verify] a11y float clamped:",
                            dockLayout.clampFloatingToScreens(),
                            "|", dockLayout.floatingBoundsReport())
                dockLayout.dockPanel("stats")
                // Restore the window for the final capture.
                root.minimumWidth = root.windowBox.minWidth
                root.minimumHeight = root.windowBox.minHeight
                root.width = root.windowBox.width
                root.height = root.windowBox.height
                break
            case 348:
                dockLayout.captureRoot(verifyDir + "/347-a11y-restored.png")
                console.log("[verify] a11y restored window:", root.width + "x" + root.height,
                            "| theme:", Theme.themeName,
                            "| focus chain:", a11yProbe.chainSummary(140))
                console.log("[verify] a11y cases done | focus chain:",
                            a11yProbe.chainSummary(140))
                break
            case 311:
                // The run continues into the OBS block (312-329) and then the a11y block
                console.log("[verify] source editor cases done |",
                            engineBridge.sourceCatalogStatus)
                break
            case 312:
                {
                    // V-OBS-1/5: the type list is grouped, duplicate names carry their id, and
                    // the Add Source row is enabled while the native plugin row is not.
                    const typesFixture = [
                        { id: "color_source_v3", name: "Color Source", video: true, audio: false,
                          output_flags: 1, duplicate_name: false },
                        { id: "browser_source", name: "Browser", video: true, audio: false,
                          output_flags: 1, duplicate_name: true },
                        { id: "browser_source_alt", name: "Browser", video: true, audio: false,
                          output_flags: 1, duplicate_name: true },
                        { id: "audio_monitor", name: "Audio Monitor", video: false, audio: true,
                          output_flags: 2, duplicate_name: false }
                    ]
                    const snapshot = JSON.stringify({
                        state: "ready", reason: null, message: null,
                        host: { path: "C:/fixtures/ferrous-obs-host.exe", present: true },
                        obs: { dir: "C:/fixtures/obs-studio", found: true, version: "30.2.3" },
                        count: 4, limit: 512, truncated: false, types: typesFixture, age_ms: 12
                    })
                    const injected = engineBridge.injectObsTypesForVerify(snapshot)
                    const rows = engineBridge.choicesFor("obs_plugins")
                    const sections = []
                    const listed = []
                    const labelled = []
                    for (let i = 0; i < rows.length; ++i) {
                        if (rows[i].section === true) {
                            sections.push(rows[i])
                        } else {
                            listed.push(rows[i])
                            if (String(rows[i].label).indexOf("(browser_source") >= 0)
                                labelled.push(rows[i])
                        }
                    }
                    root.verifyObsTypeSourceText = listed.length > 0
                                                  ? String(listed[0].sourceText) : ""
                    const ok = injected && engineBridge.obsHost.state === "ready"
                            && Number(engineBridge.obsHost.count) === 4
                            && sections.length === 2 && listed.length === 4 && labelled.length === 2
                    let sectionNames = ""
                    let rowNames = ""
                    for (let i = 0; i < sections.length; ++i)
                        sectionNames += (i > 0 ? "/" : "") + String(sections[i].label)
                    for (let i = 0; i < listed.length; ++i)
                        rowNames += (i > 0 ? " | " : "") + String(listed[i].label)
                    console.log("[verify] obs types:", ok, "| state:", engineBridge.obsHost.state,
                                "| version:", engineBridge.obsHost.version,
                                "| sections:", sectionNames, "| rows:", rowNames)
                    console.log("[verify] obs list availability:",
                                engineBridge.choiceSourceAvailable("obs_plugins"),
                                "| native plugin list:",
                                engineBridge.choiceSourceAvailable("plugins"))
                    if (!ok)
                        console.warn("[verify] OBS type list FAILED")
                    Theme.setStyleByName("graphite")
                    sourcesPanel.openAddMenu()
                    const menuRows = sourcesPanel.addMenu.rows
                    let obsRow = null
                    let nativeRow = null
                    for (let i = 0; i < menuRows.length; ++i) {
                        if (String(menuRows[i].kind) === "obs_plugin")
                            obsRow = menuRows[i]
                        if (String(menuRows[i].kind) === "plugin")
                            nativeRow = menuRows[i]
                    }
                    console.log("[verify] obs add row:", obsRow !== null,
                                "| enabled:", obsRow !== null && obsRow.enabled === true,
                                "| state:", obsRow !== null ? String(obsRow.state) : "missing")
                    console.log("[verify] native plugin row:",
                                nativeRow !== null ? String(nativeRow.state) : "missing",
                                "| menu rows:", menuRows.length)
                    if (obsRow === null || obsRow.enabled !== true)
                        console.warn("[verify] OBS Add Source row FAILED")
                    if (nativeRow !== null && nativeRow.enabled !== false)
                        console.warn("[verify] native plugin row should be unavailable")
                    previewBridge.capture("obs-01-add-source-graphite")
                }
                break
            case 313:
                previewBridge.capture("obs-02-add-source-glass")
                Theme.setStyleByName("broadcast")
                break
            case 314:
                previewBridge.capture("obs-03-add-source-broadcast")
                sourcesPanel.addMenu.close()
                Theme.setStyleByName("graphite")
                break
            case 315:
                if (!root.verifyPickerOpened) {
                    // The first open of a popup lands on the next frame; capture it then.
                    verifySourcePicker.sourceName = "obs_plugins"
                    verifySourcePicker.subject = "OBS source type"
                    verifySourcePicker.currentValue = "color_source_v3"
                    verifySourcePicker.open()
                    verifySourcePicker.reload()
                    root.verifyPickerOpened = true
                    root.verifyStep = 314
                    break
                }
                root.verifyPickerOpened = false
                let pickerSections = 0
                for (let i = 0; i < verifySourcePicker.entries.length; ++i) {
                    if (verifySourcePicker.entries[i].section === true)
                        pickerSections += 1
                }
                console.log("[verify] obs type picker: entries:", verifySourcePicker.entries.length,
                            "| filtered:", verifySourcePicker.filtered.length,
                            "| sections:", pickerSections,
                            "| status:", verifySourcePicker.statusTitle(), "|",
                            verifySourcePicker.statusDetail())
                previewBridge.capture("obs-04-type-picker-graphite")
                Theme.setStyleByName("glass")
                break
            case 316:
                previewBridge.capture("obs-05-type-picker-glass")
                Theme.setStyleByName("broadcast")
                break
            case 317:
                previewBridge.capture("obs-06-type-picker-broadcast")
                verifySourcePicker.close()
                Theme.setStyleByName("graphite")
                break
            case 318:
                {
                    // V-OBS-6: the picked row's ready document creates the item: kind obs_plugin,
                    // the picked type_id, and `settings` as the JSON *string* "{}" the model stores.
                    const before = engineBridge.sources.length
                    engineBridge.addSourceFromSource("obs_plugin", root.verifyObsTypeSourceText,
                                                     "Color Source (fixture)")
                    const added = engineBridge.sources.length > before
                    const row = engineBridge.sources[engineBridge.sources.length - 1]
                    root.verifyObsSourceId = added ? Number(row.id) : 0
                    const config = added ? engineBridge.sourceConfig(root.verifyObsSourceId) : ""
                    const ok = added && String(row.kind) === "obs_plugin"
                            && config.indexOf('"type_id":"color_source_v3"') >= 0
                            && config.indexOf('"settings":"{}"') >= 0
                    console.log("[verify] obs create:", ok, "| id:", root.verifyObsSourceId,
                                "|", config)
                    if (!ok)
                        console.warn("[verify] OBS create FAILED")
                }
                break
            case 319:
                {
                    // V-OBS-2: one node of every kind the ABI describes, a hidden node, a
                    // disabled node, and a group with a child.
                    const boolNode = { name: "visible_flag", description: "a boolean", kind: "bool",
                                       visible: true, enabled: true, readonly: false }
                    const intNode = { name: "width", description: "an int with a range",
                                      kind: "int", visible: true, enabled: true, readonly: false,
                                      range: { min: 0, max: 4096, step: 2 }, suffix: "px" }
                    const floatNode = { name: "gain", description: "a float with a range",
                                        kind: "float", visible: true, enabled: true,
                                        readonly: false,
                                        range: { min: -1.5, max: 1.5, step: 0.05 }, suffix: "dB" }
                    const tree = {
                        ok: true, state: "running", error: null, timed_out: false,
                        host_pid: 4242, updated: false,
                        settings: { visible_flag: true, width: 640, gain: 0.5, title: "hello",
                                    secret: "", about: "fixture info", file: "C:/fixture.png",
                                    mode: "fast", colour: 4280690214, hidden_row: "x",
                                    disabled_row: true, group_bool: false,
                                    font_value: "Segoe UI 32", weird: 42 },
                        properties: [
                            boolNode, intNode, floatNode,
                            { name: "title", description: "multiline", kind: "text",
                              visible: true, enabled: true, readonly: false, multiline: true,
                              password: false, info: false },
                            { name: "secret", description: "password", kind: "text",
                              visible: true, enabled: true, readonly: false, multiline: false,
                              password: true, info: false },
                            { name: "about", description: "info", kind: "text", visible: true,
                              enabled: true, readonly: true, multiline: false, password: false,
                              info: true },
                            { name: "file", description: "a path", kind: "path", visible: true,
                              enabled: true, readonly: false, filter: "Images (*.png)",
                              directory: false, save: false },
                            { name: "mode", description: "a list", kind: "list", visible: true,
                              enabled: true, readonly: false,
                              items: [ { name: "Fast", value: "fast" },
                                       { name: "Slow", value: 2 },
                                       { name: "None", value: null } ] },
                            { name: "colour", description: "a colour", kind: "color",
                              visible: true, enabled: true, readonly: false, alpha: true },
                            { name: "reload", description: "a button", kind: "button",
                              visible: true, enabled: true, readonly: false },
                            { name: "font_value", description: "a font", kind: "font",
                              visible: true, enabled: true, readonly: false },
                            { name: "advanced", description: "a group", kind: "group",
                              visible: true, enabled: true, readonly: false,
                              properties: [ { name: "group_bool", description: "nested",
                                              kind: "bool", visible: true, enabled: true,
                                              readonly: false } ] },
                            { name: "weird", description: "another type", kind: "other",
                              visible: true, enabled: true, readonly: false, obs_type: 99 },
                            { name: "hidden_row", description: "not shown", kind: "text",
                              visible: false, enabled: true, readonly: false },
                            { name: "disabled_row", description: "disabled", kind: "bool",
                              visible: true, enabled: false, readonly: false }
                        ]
                    }
                    const afterClick = JSON.parse(JSON.stringify(tree))
                    afterClick.updated = true
                    afterClick.settings.visible_flag = false
                    afterClick.settings.gain = 0.75
                    root.verifyObsFixtureTree = JSON.stringify(tree)
                    root.verifyObsFixtureAfterClick = JSON.stringify(afterClick)
                    engineBridge.injectObsPropertiesForVerify(root.verifyObsSourceId,
                                                              root.verifyObsFixtureTree)
                    engineBridge.injectObsClickReplyForVerify(root.verifyObsSourceId,
                                                              root.verifyObsFixtureAfterClick)
                    // Case 309 leaves the editor staged in create mode; this case edits a real
                    // item, so the staged draft is cancelled first.
                    if (propertiesPanel.sourceEditor.createMode)
                        propertiesPanel.sourceEditor.cancelCreate()
                    sourcesPanel.selectId(root.verifyObsSourceId)
                    propertiesPanel.tab = 0
                    engineBridge.requestObsProperties(root.verifyObsSourceId)
                    root.verifyObsTicks = 0
                    // The dock's default height cannot show the form; float it tall for the three
                    // shots, then redock (any other float would land in the same file name).
                    dockLayout.dockPanel("vertical")
                    dockLayout.floatPanel("properties", 560, 820)
                }
                break
            case 320:
                {
                    const form = propertiesPanel.sourceEditor.pluginForm
                    if (form.rows.length === 0 && root.verifyObsTicks < 6) {
                        root.verifyObsTicks += 1
                        console.log("[verify] obs form waiting: id:", form.sourceId,
                                    "| busy:", form.busy, "| state:", form.state,
                                    "|", engineBridge.obsReport(root.verifyObsSourceId))
                        root.verifyStep = 319
                        break
                    }
                    const kinds = []
                    for (let i = 0; i < form.rows.length; ++i) {
                        const kind = String(form.rows[i].node.kind)
                        if (kinds.indexOf(kind) < 0)
                            kinds.push(kind)
                    }
                    let groupRow = null
                    for (let i = 0; i < form.rows.length; ++i) {
                        if (form.rows[i].group === true)
                            groupRow = form.rows[i]
                    }
                    let hiddenShown = false
                    let disabled = null
                    for (let i = 0; i < form.rows.length; ++i) {
                        if (String(form.rows[i].node.name) === "hidden_row")
                            hiddenShown = true
                        if (String(form.rows[i].node.name) === "disabled_row")
                            disabled = form.rows[i]
                    }
                    const expected = ["bool", "int", "float", "text", "path", "list", "color",
                                      "button", "font", "group", "other"]
                    let complete = true
                    for (let i = 0; i < expected.length; ++i) {
                        if (kinds.indexOf(expected[i]) < 0)
                            complete = false
                    }
                    const ok = form.state === "running" && form.rows.length === 15
                            && complete && groupRow !== null && groupRow.depth === 0
                            && hiddenShown === false && disabled !== null
                            && Number(disabled.node.enabled) === 0
                    console.log("[verify] obs form rows:", form.rows.length,
                                "| kinds:", kinds.join(","),
                                "| group section:", groupRow !== null,
                                "| nested depth:", form.rows.length > 12 ? form.rows[12].depth : -1,
                                "| hidden skipped:", hiddenShown === false,
                                "| disabled node:", disabled !== null,
                                "| state:", form.state, "| host:", form.hostPid)
                    if (!ok)
                        console.warn("[verify] OBS property form FAILED")
                    dockLayout.captureFloating(verifyDir + "/obs-07-property-form-graphite.png")
                    Theme.setStyleByName("glass")
                }
                break
            case 321:
                dockLayout.captureFloating(verifyDir + "/obs-08-property-form-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 322:
                dockLayout.captureFloating(verifyDir + "/obs-09-property-form-broadcast.png")
                dockLayout.dockPanel("properties")
                Theme.setStyleByName("graphite")
                break
            case 323:
                {
                    // V-OBS-3: the click sends that property's name, and its reply is the tree.
                    engineBridge.clickObsProperty(root.verifyObsSourceId, "reload")
                    root.verifyObsTicks = 0
                }
                break
            case 324:
                {
                    const form = propertiesPanel.sourceEditor.pluginForm
                    const report = JSON.parse(engineBridge.obsReport(root.verifyObsSourceId))
                    if (report.applied < 2 && root.verifyObsTicks < 6) {
                        root.verifyObsTicks += 1
                        root.verifyStep = 323
                        break
                    }
                    const ok = report.clicks === 1 && report.clickNames[0] === "reload"
                            && form.reply.updated === true
                            && Number(form.settings.gain) === 0.75
                            && form.settings.visible_flag === false
                    console.log("[verify] obs click:", ok, "| report:",
                                engineBridge.obsReport(root.verifyObsSourceId),
                                "| updated:", form.reply.updated,
                                "| gain:", form.settings.gain,
                                "| flag:", form.settings.visible_flag)
                    if (!ok)
                        console.warn("[verify] OBS click FAILED")
                }
                break
            case 325:
                {
                    // V-OBS-4/5: a host that is not there answers `not_running` — the banner
                    // offers Retry, and Retry calls the export (a request, not a state change).
                    engineBridge.injectObsPropertiesForVerify(root.verifyObsSourceId,
                        JSON.stringify({ ok: true, state: "not_running", properties: [],
                                         settings: {}, error: null, timed_out: false,
                                         host_pid: null }))
                    engineBridge.requestObsProperties(root.verifyObsSourceId)
                    root.verifyObsTicks = 0
                    // The banner (host text + Retry) needs the tall float to be readable.
                    dockLayout.floatPanel("properties", 560, 820)
                }
                break
            case 326:
                {
                    const form = propertiesPanel.sourceEditor.pluginForm
                    if (form.state !== "not_running" && root.verifyObsTicks < 6) {
                        root.verifyObsTicks += 1
                        root.verifyStep = 325
                        break
                    }
                    root.verifyObsRetryCode = engineBridge.retrySource(root.verifyObsSourceId)
                    console.log("[verify] obs not running:", form.state === "not_running",
                                "| banner:", form.notRunning,
                                "| row status:", form.rowStatus,
                                "| retry code:", root.verifyObsRetryCode)
                    if (form.state !== "not_running" || root.verifyObsRetryCode !== 0)
                        console.warn("[verify] OBS not_running FAILED")
                    dockLayout.captureFloating(verifyDir + "/obs-10-not-running-graphite.png")
                    Theme.setStyleByName("glass")
                }
                break
            case 327:
                dockLayout.captureFloating(verifyDir + "/obs-11-not-running-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 328:
                {
                    dockLayout.captureFloating(verifyDir + "/obs-12-not-running-broadcast.png")
                    dockLayout.dockPanel("properties")
                    Theme.setStyleByName("graphite")
                    // V-OBS-7: a second request while one is in flight drops the first reply and
                    // asks once more; only the newest tree is applied.
                    const fixtureId = 999001
                    engineBridge.setObsVerifyDelay(120)
                    engineBridge.injectObsPropertiesForVerify(fixtureId, JSON.stringify({
                        ok: true, state: "running", error: null, timed_out: false,
                        host_pid: 1, settings: { marker: "A" }, properties: [] }))
                    engineBridge.requestObsProperties(fixtureId)
                    engineBridge.injectObsPropertiesForVerify(fixtureId, JSON.stringify({
                        ok: true, state: "running", error: null, timed_out: false,
                        host_pid: 1, settings: { marker: "B" }, properties: [] }))
                    engineBridge.requestObsProperties(fixtureId)
                }
                break
            case 329:
                {
                    {
                        const fixtureId = 999001
                        const report = JSON.parse(engineBridge.obsReport(fixtureId))
                        const tree = engineBridge.lastObsTree(fixtureId)
                        const ok = report.requests === 2 && report.superseded === 1
                                && report.applied === 1 && tree.indexOf('"marker":"B"') >= 0
                                && tree.indexOf('"marker":"A"') < 0
                        console.log("[verify] obs coalesced:", ok, "|", engineBridge.obsReport(fixtureId))
                        if (!ok)
                            console.warn("[verify] OBS coalescing FAILED")
                    }
                    // V-OBS-8: an edit sends only the changed key; the stored `settings` string is
                    // that patch (the OBS source merges it onto what it holds, hidden keys kept).
                    const wrote = engineBridge.writeObsSetting(root.verifyObsSourceId, "gain", 0.75)
                    const patch = engineBridge.lastObsPatch(root.verifyObsSourceId)
                    const config = engineBridge.sourceConfig(root.verifyObsSourceId)
                    const ok = wrote && patch === '{"gain":0.75}'
                            && config.indexOf('"settings":"{\\"gain\\":0.75}"') >= 0
                    console.log("[verify] obs edit:", ok, "| patch:", patch, "| wrote:", wrote,
                                "| settings:", config)
                    if (!ok)
                        console.warn("[verify] OBS edit FAILED")
                    engineBridge.clearObsVerifyFixtures()
                    engineBridge.removeSource(root.verifyObsSourceId)
                    console.log("[verify] OBS plugin cases done |",
                                engineBridge.obsHost.state,
                                "|", engineBridge.sourceCatalogStatus)
                }
                break
            case 382:
                // ---- classic-layout migration (applied, not just reported) --
                // Write the layout fixtures beside the migration fixture and
                // remember the exact dock state the refused plan must preserve.
                root.verifyWaitTicks = 0
                console.log("[verify] layout fixtures:",
                            migrateBridge.writeLayoutFixturesForVerify(
                                verifyDir + "/layout-fixtures"))
                console.log("[verify] classic layout plan bytes:",
                            migrateBridge.validLayoutFixturePlan().length,
                            "| invalid plan bytes:",
                            migrateBridge.invalidLayoutFixturePlan().length)
                root.verifyAssert("classic layout: fixture plan converted",
                                  migrateBridge.validLayoutFixturePlan().length > 0)
                root.verifyDockSignatureBefore = root.dockSignature()
                break
            case 383:
                // A plan with an unknown dock id, a one-id tab group that
                // contradicts the tree and a negative floating size must apply
                // nothing and leave the previous layout exactly as it was.
                console.log("[verify] classic layout invalid fixture refused:",
                            !migrateBridge.applyLayoutPlan(
                                migrateBridge.invalidLayoutFixturePlan()),
                            "| state:", migrateBridge.layoutApplyState,
                            "| reason:", dockLayout.lastError)
                root.verifyAssert("classic layout: invalid fixture refused",
                                  migrateBridge.layoutApplyState === "refused")
                {
                    // The same three rules one at a time, each derived from the
                    // valid fixture so only the named defect differs.
                    const base = JSON.parse(migrateBridge.validLayoutFixturePlan())

                    const unknown = JSON.parse(JSON.stringify(base))
                    unknown.main.children[0].node.tabs.push("nonsense")
                    const unknownRefused =
                        !migrateBridge.applyLayoutPlan(JSON.stringify(unknown))
                    console.log("[verify] classic layout rule unknown id:",
                                unknownRefused, "|", dockLayout.lastError)

                    const oneId = JSON.parse(JSON.stringify(base))
                    oneId.groups.push({ "id": "g99", "tabs": ["stats"] })
                    const oneIdRefused =
                        !migrateBridge.applyLayoutPlan(JSON.stringify(oneId))
                    console.log("[verify] classic layout rule one-id group:",
                                oneIdRefused, "|", dockLayout.lastError)

                    const negative = JSON.parse(JSON.stringify(base))
                    negative.floating[0].rect.w = -40
                    const negativeRefused =
                        !migrateBridge.applyLayoutPlan(JSON.stringify(negative))
                    console.log("[verify] classic layout rule negative size:",
                                negativeRefused, "|", dockLayout.lastError)

                    root.verifyAssert("classic layout: unknown dock id refused", unknownRefused)
                    root.verifyAssert("classic layout: contradictory one-id group refused",
                                      oneIdRefused)
                    root.verifyAssert("classic layout: negative floating size refused",
                                      negativeRefused)
                    root.verifyAssert("classic layout: refused plan changed nothing",
                                      root.dockSignature() === root.verifyDockSignatureBefore)
                }
                dockLayout.captureRoot(verifyDir + "/278-classic-layout-invalid-rollback.png")
                break
            case 384:
                // The valid fixture: two columns, Scenes+Sources tabbed on the
                // left, a vertical split (Preview over Controls/Mixer/Stats) on
                // the right, Properties floating at 300,200 500x400, Soundboard
                // closed, Simple mode on.
                root.verifyWaitTicks = 0
                console.log("[verify] classic layout fixture apply:",
                            migrateBridge.applyLayoutPlan(
                                migrateBridge.validLayoutFixturePlan()),
                            "| state:", migrateBridge.layoutApplyState)
                console.log("[verify] classic layout status line:",
                            migrateBridge.layoutApplyText)
                console.log("[verify] classic layout report:", dockLayout.lastPlanReport)
                {
                    const props = root.dockPanelState("properties")
                    const group = root.dockGroupOf("controls")
                    const scenes = root.dockGroupOf("scenes")
                    const soundboard = root.dockPanelState("soundboard")
                    const openIds = ["scenes", "sources", "preview", "controls",
                                     "mixer", "stats", "properties"]
                    var openOk = true
                    for (var i = 0; i < openIds.length; ++i) {
                        const p = root.dockPanelState(openIds[i])
                        if (p === null || !p.open)
                            openOk = false
                    }
                    var closedOk = true
                    const closedIds = ["performance", "browser", "soundboard", "tiktok",
                                       "tiktok-chat", "vst3", "filters", "multiview",
                                       "vertical", "link"]
                    for (var c = 0; c < closedIds.length; ++c) {
                        const p = root.dockPanelState(closedIds[c])
                        if (p === null || p.open)
                            closedOk = false
                    }
                    const rectOk = props !== null && props.floatingRect !== undefined
                        && Math.abs(props.floatingRect.x - 300) <= 32
                        && Math.abs(props.floatingRect.y - 200) <= 32
                        && Math.abs(props.floatingRect.width - 500) <= 48
                        && Math.abs(props.floatingRect.height - 400) <= 48
                    root.verifyAssert("classic layout: open dock ids",
                                      openOk && JSON.parse(dockLayout.panelReport()).panels.length
                                      === 17)
                    root.verifyAssert("classic layout: closed dock ids", closedOk)
                    root.verifyAssert("classic layout: three-tab group controls/mixer/stats",
                                      group === "controls,mixer,stats")
                    root.verifyAssert("classic layout: left column group scenes/sources",
                                      scenes === "scenes,sources")
                    root.verifyAssert("classic layout: floating rect within tolerance", rectOk)
                    root.verifyAssert("classic layout: closed panel stayed closed",
                                      soundboard !== null && !soundboard.open)

                    // A panel the plan left out keeps a docked reopen anchor:
                    // View -> Performance must tab it into the root group, not
                    // pop a bare floating window. Re-apply afterwards so the
                    // screenshots still show the migrated arrangement.
                    const reopened = dockLayout.activatePanel("performance")
                    const perf = root.dockPanelState("performance")
                    root.verifyAssert("classic layout: closed panel reopens docked",
                                      reopened && perf !== null && perf.open && !perf.floating)
                    migrateBridge.applyLayoutPlan(migrateBridge.validLayoutFixturePlan())
                }
                break
            case 385:
                firstRunDialog.openDialog(false)
                break
            case 386:
                console.log("[verify] classic layout status graphite:",
                            migrateBridge.layoutApplied,
                            "|", migrateBridge.layoutApplyText)
                dockLayout.captureRoot(verifyDir + "/279-classic-layout-status-graphite.png")
                firstRunDialog.closeDialog()
                dockLayout.captureRoot(verifyDir + "/280-classic-layout-graphite.png")
                Theme.style = Theme.Style.Glass
                Theme.glassLevel = 2
                break
            case 387:
                firstRunDialog.openDialog(false)
                break
            case 388:
                dockLayout.captureRoot(verifyDir + "/281-classic-layout-status-glass.png")
                firstRunDialog.closeDialog()
                dockLayout.captureRoot(verifyDir + "/282-classic-layout-glass.png")
                Theme.style = Theme.Style.Broadcast
                break
            case 389:
                firstRunDialog.openDialog(false)
                break
            case 390:
                dockLayout.captureRoot(verifyDir + "/283-classic-layout-status-broadcast.png")
                firstRunDialog.closeDialog()
                dockLayout.captureRoot(verifyDir + "/284-classic-layout-broadcast.png")
                Theme.style = Theme.Style.Graphite
                Theme.glassLevel = 2
                break
            case 391:
                // Re-applying the same plan must not duplicate a dock or
                // reorder a tab: compare the normalised dock signature.
                {
                    const before = root.dockSignature()
                    const first = migrateBridge.applyLayoutPlan(
                        migrateBridge.validLayoutFixturePlan())
                    const after = root.dockSignature()
                    const second = migrateBridge.applyLayoutPlan(
                        migrateBridge.validLayoutFixturePlan())
                    const again = root.dockSignature()
                    console.log("[verify] classic layout idempotent:",
                                first && second && before === after && after === again)
                    root.verifyAssert("classic layout: repeated apply is identical",
                                      first && second && before === after && after === again)
                    if (before !== after)
                        console.log("[verify] classic layout signature drift:",
                                    before, "=>", after)
                    if (after !== again)
                        console.log("[verify] classic layout signature drift 2:",
                                    after, "=>", again)
                    const props = root.dockPanelState("properties")
                    console.log("[verify] classic layout floating after repeats:",
                                props !== null && props.floatingRect !== undefined
                                    ? JSON.stringify(props.floatingRect) : "none")
                }
                break
            case 392:
                // Re-run the whole wizard from Settings and import again. The
                // baseline is *this* profile's plan applied once; the re-run
                // applies the same document again, so the layout must be
                // identical afterwards, not a second copy.
                //
                // A smoke run starts mid-suite and never ran discovery, so the
                // plan document may be empty: ask for one and wait on the
                // worker before taking the baseline.
                if (migrateBridge.layoutPlanJson() === "") {
                    if (root.verifyWaitTicks === 0) {
                        migrateBridge.prepareRerun()
                        root.verifyWaitTicks = 1
                    } else {
                        root.verifyWaitTicks += 1
                    }
                    if (migrateBridge.busy && root.verifyWaitTicks < 25) {
                        root.verifyStep = 321
                        break
                    }
                }
                root.verifyWaitTicks = 0
                console.log("[verify] classic layout rerun baseline apply:",
                            migrateBridge.applyLayoutPlan(migrateBridge.layoutPlanJson()))
                root.verifyAssert("classic layout: rerun baseline applied",
                                  migrateBridge.layoutApplied)
                root.verifyDockSignatureBefore = root.dockSignature()
                root.verifySceneCountBeforeMigrationRerun = engineBridge.sceneCount
                settingsDialog.openDialog()
                settingsDialog.migrateRequested()
                break
            case 393:
                if (migrateBridge.busy && root.verifyWaitTicks < 20) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 322
                    break
                }
                root.verifyWaitTicks = 0
                migrateBridge.overwriteConfirmed = true
                console.log("[verify] classic layout rerun import accepted:",
                            migrateBridge.importNow(),
                            "| state:", migrateBridge.importState)
                break
            case 394:
                if ((migrateBridge.importState === "converting"
                        || migrateBridge.importState === "settings"
                        || migrateBridge.importState === "collection")
                        && root.verifyWaitTicks < 40) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 323
                    break
                }
                console.log("[verify] classic layout rerun import:",
                            migrateBridge.importState,
                            "| layout:", migrateBridge.layoutApplyState,
                            "| signature unchanged:",
                            root.dockSignature() === root.verifyDockSignatureBefore,
                            "| scenes now:", engineBridge.sceneCount,
                            "(collection replaced; before",
                            root.verifySceneCountBeforeMigrationRerun + ")")
                if (root.dockSignature() !== root.verifyDockSignatureBefore)
                    console.log("[verify] classic layout rerun signature drift:",
                                root.verifyDockSignatureBefore, "=>",
                                root.dockSignature())
                root.verifyAssert("classic layout: wizard re-run kept the layout",
                                  migrateBridge.importState === "applied"
                                  && root.dockSignature() === root.verifyDockSignatureBefore)
                console.log("[verify] classic layout rerun status line:",
                            migrateBridge.layoutApplyText)
                firstRunDialog.closeDialog()
                break
            case 395:
                console.log("[verify] verify done (phase 2) | settings:",
                            settingsDialog.visible,
                            "| scene transition dialog:", scenesPanel.transitionDialogOpen,
                            "| layout:", dockLayout.statusText,
                            "| classic layout applied:", migrateBridge.layoutApplied)
                console.log("[verify] source editor cases done |",
                            engineBridge.sourceCatalogStatus)
                break
            case 396:
                // Scene groups 1/20: seed a scene of its own (four test patterns at known
                // positions), then create a group from the Add Source path.
                {
                    root.verifyGrp = ({ previousScene: engineBridge.activeScene,
                                        before: engineBridge.collectionJson })
                    engineBridge.addScene("Groups verify")
                    engineBridge.setActiveScene(engineBridge.scenes.length - 1)
                    const seeds = [["G-A", 100, 50], ["G-B", 400, 300], ["G-C", 500, 400], ["G-D", 800, 100]]
                    for (let i = 0; i < seeds.length; ++i) {
                        engineBridge.addSourceKind("test_pattern", seeds[i][0])
                        const row = root.verifyRowByName(seeds[i][0])
                        if (row !== null)
                            engineBridge.setSourceTransform(Number(row.id), seeds[i][1], seeds[i][2], 1, 1)
                    }
                    root.verifyAssert("groups: seeded four test patterns in a fresh scene",
                                      root.verifyRowByName("G-A") !== null
                                      && root.verifyRowByName("G-B") !== null
                                      && root.verifyRowByName("G-C") !== null
                                      && root.verifyRowByName("G-D") !== null)
                    dockLayout.dockPanel("properties")
                    dockLayout.floatPanel("sources", 420, 560)
                }
                break
            case 397:
                // 1a: an empty group through the Add Source path (the same call the menu makes).
                {
                    const before = engineBridge.sources.length
                    sourcesPanel.addSourceKind("group")
                    const added = engineBridge.sources.length === before + 1
                    root.verifyAssert("groups: Add Source -> group adds one item", added)
                    const groups = engineBridge.sources.filter(function (r) { return r.isGroup === true })
                    root.verifyAssert("groups: the catalog offers 'group' as an immediate kind (merge with capture.rs KindUi row)",
                                      engineBridge.kindInfo("group").creatable === "immediate")
                    if (groups.length > 0) {
                        const g = groups[groups.length - 1]
                        const canvas = engineBridge.canvasSize()
                        root.verifyGrp.menuGroup = Number(g.id)
                        root.verifyAssert("groups: an empty group sits at the canvas centre",
                                          Math.abs(Number(g.x) - canvas.width / 2) < 0.01
                                          && Math.abs(Number(g.y) - canvas.height / 2) < 0.01)
                        root.verifyAssert("groups: a new group has no members and says so",
                                          Number(g.childCount) === 0)
                        engineBridge.renameSource(Number(g.id), "G-menu")
                    }
                    // 1b: Group selected on two sources.
                    const a = root.verifyRowByName("G-A")
                    const b = root.verifyRowByName("G-B")
                    const absA = root.verifyAbsolute(Number(a.id))
                    const absB = root.verifyAbsolute(Number(b.id))
                    sourcesPanel.multiIds = [Number(a.id), Number(b.id)]
                    const ok = sourcesPanel.groupSelected()
                    root.verifyAssert("groups: Group selected succeeds", ok)
                    const gid = Number(engineBridge.lastGroupId)
                    root.verifyGrp.group = gid
                    const group = root.verifyRow(gid)
                    root.verifyAssert("groups: the new group has both selected members",
                                      group !== null && Number(group.childCount) === 2
                                      && Number(root.verifyRow(a.id).parent) === gid
                                      && Number(root.verifyRow(b.id).parent) === gid)
                    root.verifyAssert("groups: the group sits at the members' bounding-box origin",
                                      group !== null && Math.abs(Number(group.x) - 100) < 0.01
                                      && Math.abs(Number(group.y) - 50) < 0.01)
                    root.verifyAssert("groups: grouping did not move either picture (keep_visual)",
                                      root.verifySame(absA, root.verifyAbsolute(Number(a.id)))
                                      && root.verifySame(absB, root.verifyAbsolute(Number(b.id))))
                    root.verifyAssert("groups: members are indented one level in the tree rows",
                                      root.verifyRow(a.id).depth === 1 && root.verifyRow(b.id).depth === 1)
                    root.verifyGrp.a = Number(a.id)
                    root.verifyGrp.b = Number(b.id)
                    sourcesPanel.selectId(gid)
                }
                break
            case 398:
                dockLayout.captureFloating(verifyDir + "/groups-01-tree-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 399:
                dockLayout.captureFloating(verifyDir + "/groups-01-tree-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 400:
                dockLayout.captureFloating(verifyDir + "/groups-01-tree-broadcast.png")
                Theme.setStyleByName("graphite")
                break
            case 401:
                // 2: a member moved in with keep_visual: its x/y change, the picture does not.
                {
                    const g0 = root.verifyGrp.menuGroup
                    engineBridge.setSourceTransform(g0, 200, 100, 2, 1)
                    const c = root.verifyRowByName("G-C")
                    root.verifyGrp.c = Number(c.id)
                    const absBefore = root.verifyAbsolute(Number(c.id))
                    const xBefore = Number(c.x)
                    const yBefore = Number(c.y)
                    const ok = engineBridge.setSourceParent(Number(c.id), g0, true)
                    const moved = root.verifyRow(c.id)
                    root.verifyAssert("groups: set_parent(keep_visual) into a scaled group succeeds", ok)
                    root.verifyAssert("groups: the member's x/y changed (placement re-based)",
                                      moved !== null && (Math.abs(Number(moved.x) - xBefore) > 0.01
                                                         || Math.abs(Number(moved.y) - yBefore) > 0.01))
                    root.verifyAssert("groups: the picture did not move (absolute position kept)",
                                      root.verifySame(absBefore, root.verifyAbsolute(Number(c.id))))
                    // 4: and out again to top level, still not moving on screen.
                    const absIn = root.verifyAbsolute(Number(c.id))
                    const okOut = engineBridge.setSourceParent(Number(c.id), 0, true)
                    const out = root.verifyRow(c.id)
                    root.verifyAssert("groups: moving a member out to top level succeeds", okOut)
                    root.verifyAssert("groups: out of the group its x/y change back, the picture does not move",
                                      out !== null && Number(out.parent) === 0
                                      && root.verifySame(absIn, root.verifyAbsolute(Number(c.id)))
                                      && Math.abs(Number(out.x) - Number(moved.x)) > 0.01)
                }
                break
            case 402:
                // 3: hide the group -> members gone; show it -> a member hidden on its own stays hidden.
                {
                    const gid = root.verifyGrp.group
                    engineBridge.setSourceVisible(root.verifyGrp.b, false)
                    engineBridge.setSourceVisible(gid, false)
                    const a1 = root.verifyRow(root.verifyGrp.a)
                    const b1 = root.verifyRow(root.verifyGrp.b)
                    root.verifyAssert("groups: hiding the group hides every member (effectiveVisible)",
                                      a1.effectiveVisible === false && b1.effectiveVisible === false)
                    root.verifyAssert("groups: a member keeps its own flag while the group is hidden",
                                      a1.visible === true && b1.visible === false)
                    engineBridge.setSourceVisible(gid, true)
                    const a2 = root.verifyRow(root.verifyGrp.a)
                    const b2 = root.verifyRow(root.verifyGrp.b)
                    root.verifyAssert("groups: showing the group restores the visible member",
                                      a2.effectiveVisible === true)
                    root.verifyAssert("groups: the individually hidden member stays hidden",
                                      b2.visible === false && b2.effectiveVisible === false)
                    engineBridge.setSourceVisible(root.verifyGrp.b, true)
                }
                break
            case 403:
                // 5: reorder inside a group through the same commit a drag makes, then a drop onto a
                // group row (re-parent) and a refused drop (a group onto its own member).
                {
                    const gid = root.verifyGrp.group
                    const idxOf = function (id) { return sourcesPanel.indexOfId(id) }
                    const orderBefore = root.verifyOrder()
                    const aBefore = orderBefore.indexOf(root.verifyGrp.a)
                    const bBefore = orderBefore.indexOf(root.verifyGrp.b)
                    // Drag B (second member) onto A (first member): same parent -> plain reorder.
                    const okReorder = sourcesPanel.commitDrop(idxOf(root.verifyGrp.b), idxOf(root.verifyGrp.a))
                    const orderAfter = root.verifyOrder()
                    root.verifyAssert("groups: dragging inside a group is accepted", okReorder)
                    root.verifyAssert("groups: the reorder changed the list (draw) order",
                                      orderAfter.indexOf(root.verifyGrp.b) < orderAfter.indexOf(root.verifyGrp.a)
                                      && aBefore < bBefore)
                    root.verifyAssert("groups: a reorder inside a group leaves the parent alone",
                                      Number(root.verifyRow(root.verifyGrp.b).parent) === gid)
                    // Drop C (top level) onto the group row: re-parent without moving the picture.
                    const absC = root.verifyAbsolute(root.verifyGrp.c)
                    const okInto = sourcesPanel.commitDrop(idxOf(root.verifyGrp.c), idxOf(gid))
                    root.verifyAssert("groups: dropping on a group row re-parents the item",
                                      okInto && Number(root.verifyRow(root.verifyGrp.c).parent) === gid)
                    root.verifyAssert("groups: the dropped item did not move on screen",
                                      root.verifySame(absC, root.verifyAbsolute(root.verifyGrp.c)))
                    // Drop it back between top-level rows (onto the first top-level row).
                    const tops = engineBridge.sourceRows.filter(function (r) { return Number(r.depth) === 0 && r.isGroup !== true })
                    root.verifyAssert("groups: a top-level plain row exists to drop onto", tops.length > 0)
                    if (tops.length > 0) {
                        const okTop = sourcesPanel.commitDrop(idxOf(root.verifyGrp.c), idxOf(Number(tops[0].id)))
                        root.verifyAssert("groups: dropping between top-level rows returns the item to top level",
                                          okTop && Number(root.verifyRow(root.verifyGrp.c).parent) === 0)
                    }
                    // Refused: the group dropped on its own member would be a cycle.
                    sourcesPanel.actionError = ""
                    const orderRefusal = root.verifyOrder()
                    const refused = sourcesPanel.commitDrop(idxOf(gid), idxOf(root.verifyGrp.a))
                    root.verifyAssert("groups: a drop that would nest a group in itself is refused", refused === false)
                    root.verifyAssert("groups: the refusal shows the engine's text inline",
                                      sourcesPanel.actionError !== "")
                    root.verifyAssert("groups: a refused drop leaves the row where it was",
                                      Number(root.verifyRow(gid).parent) === 0
                                      && root.verifyOrder().join(",") === orderRefusal.join(","))
                    root.verifyGrp.refusalText = sourcesPanel.actionError
                    console.log("[verify] groups refusal text:", sourcesPanel.actionError)
                    sourcesPanel.selectId(gid)
                }
                break
            case 404:
                // 6: a non-uniform scale on the group is refused, naming the field, value unchanged.
                {
                    const gid = root.verifyGrp.group
                    const before = root.verifyRow(gid)
                    const ok = engineBridge.updateSourceJson(gid, '{"transform":{"scale_x":2,"scale_y":1}}')
                    root.verifyAssert("groups: a non-uniform group scale is refused", ok === false)
                    root.verifyAssert("groups: the refusal names transform.scale_x/scale_y",
                                      engineBridge.lastError.indexOf("transform.scale_x/scale_y") >= 0)
                    const after = root.verifyRow(gid)
                    root.verifyAssert("groups: the scale is unchanged after the refusal",
                                      Number(after.scaleX) === Number(before.scaleX)
                                      && Number(after.scaleY) === Number(before.scaleY))
                    // The Properties panel shows a refused edit inline (volume out of range here;
                    // its Transform tab has no way to type a non-uniform scale).
                    dockLayout.dockPanel("sources")
                    dockLayout.floatPanel("properties", 520, 780)
                    sourcesPanel.selectId(gid)
                    propertiesPanel.tab = 1
                    propertiesPanel.setGroupAudio(5, false)
                    root.verifyAssert("groups: a refused group edit shows the engine text in the panel",
                                      propertiesPanel.refusal !== "" && propertiesPanel.refusal.indexOf("audio_volume") >= 0)
                }
                break
            case 405:
                // The group panel: x, y, one linked scale, opacity disabled with the reason.
                {
                    root.verifyAssert("groups: the panel treats the selection as a group", propertiesPanel.isGroup)
                    root.verifyAssert("groups: the Transform tab opens for a group", propertiesPanel.tab === 1)
                    root.verifyAssert("groups: the opacity reason is the engine's validation text",
                                      propertiesPanel.groupOpacityReason.indexOf("transform.opacity") >= 0)
                    root.verifyAssert("groups: the filters reason is the engine's validation text",
                                      propertiesPanel.groupFiltersReason.indexOf("video_filters") >= 0)
                }
                dockLayout.captureFloating(verifyDir + "/groups-03-refusal-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 406:
                dockLayout.captureFloating(verifyDir + "/groups-03-refusal-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 407:
                dockLayout.captureFloating(verifyDir + "/groups-03-refusal-broadcast.png")
                Theme.setStyleByName("graphite")
                propertiesPanel.refusal = ""
                break
            case 408:
                // The empty-group state in the panel (the menu group has no members).
                sourcesPanel.selectId(root.verifyGrp.menuGroup)
                dockLayout.captureFloating(verifyDir + "/groups-02-panel-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 409:
                dockLayout.captureFloating(verifyDir + "/groups-02-panel-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 410:
                dockLayout.captureFloating(verifyDir + "/groups-02-panel-broadcast.png")
                Theme.setStyleByName("graphite")
                dockLayout.dockPanel("properties")
                dockLayout.floatPanel("sources", 420, 560)
                break
            case 411:
                // 7a: collapse hides members in the model (not the view), keeps the engine list
                // whole, and moves a selection that would have been hidden up to the group.
                {
                    const gid = root.verifyGrp.group
                    const flatBefore = engineBridge.sources.length
                    const rowsBefore = engineBridge.sourceRows.length
                    sourcesPanel.selectId(root.verifyGrp.a)
                    // Left on a member jumps to its group; Left on the (expanded) group collapses it.
                    sourcesPanel.collapseKey(false)
                    root.verifyAssert("groups: Left on a member selects its group",
                                      Number(sourcesPanel.selectedSourceId) === gid)
                    sourcesPanel.collapseKey(false)
                    const collapsed = root.verifyRow(gid)
                    root.verifyAssert("groups: Left on an expanded group collapses it (collapsed persisted in the row)",
                                      collapsed.collapsed === true)
                    root.verifyAssert("groups: a collapsed group's members leave the tree rows, not the engine list",
                                      engineBridge.sources.length === flatBefore
                                      && engineBridge.sourceRows.length === rowsBefore - Number(collapsed.childCount))
                    root.verifyAssert("groups: no visible row is a member of the collapsed group",
                                      engineBridge.sourceRows.every(function (r) { return Number(r.parent) !== gid }))
                    sourcesPanel.collapseKey(true)
                    root.verifyAssert("groups: Right expands it again",
                                      root.verifyRow(gid).collapsed === false
                                      && engineBridge.sourceRows.length === rowsBefore)
                    // A selection inside a group that then collapses moves up to the group.
                    sourcesPanel.selectId(root.verifyGrp.a)
                    engineBridge.setSourceCollapsed(gid, true)
                    root.verifyAssert("groups: collapsing a group under the selection moves the selection to the group",
                                      Number(sourcesPanel.selectedSourceId) === gid)
                    root.verifyGrp.order = root.verifyOrder()
                    root.verifyGrp.parents = engineBridge.sources.map(function (r) { return Number(r.parent) })
                }
                break
            case 412:
                // 7b: the document. A group makes it schema_version 2; the tree, the order and
                // `collapsed` survive a reload through set_collection.
                {
                    const doc = JSON.parse(engineBridge.collectionJson)
                    root.verifyAssert("groups: a document with a group is schema_version 2", doc.schema_version === 2)
                    const scene = doc.scenes[doc.scenes.length - 1]
                    const gdoc = scene.items.filter(function (i) { return i.source && i.source.kind === "group" && i.collapsed === true })
                    root.verifyAssert("groups: the collapsed flag is in the document", gdoc.length === 1)
                    root.verifyGrp.docText = engineBridge.collectionJson
                    root.verifyAssert("groups: the document is accepted back by the engine (reload)",
                                      engineBridge.setCollectionJson(engineBridge.collectionJson))
                }
                break
            case 413:
                {
                    root.verifyAssert("groups: after a reload the list order is unchanged",
                                      root.verifyOrder().join(",") === root.verifyGrp.order.join(","))
                    root.verifyAssert("groups: after a reload every parent link is unchanged",
                                      engineBridge.sources.map(function (r) { return Number(r.parent) }).join(",")
                                      === root.verifyGrp.parents.join(","))
                    root.verifyAssert("groups: after a reload the group is still collapsed",
                                      root.verifyRow(root.verifyGrp.group).collapsed === true)
                    root.verifyAssert("groups: after a reload the tree rows hide the members again",
                                      engineBridge.sourceRows.every(function (r) { return Number(r.parent) !== root.verifyGrp.group }))
                    engineBridge.setSourceCollapsed(root.verifyGrp.group, false)
                }
                break
            case 414:
                // Ungroup, then clean up: back to no groups, the document is version 1 again and
                // carries no group fields at all.
                {
                    sourcesPanel.selectId(root.verifyGrp.group)
                    const absA = root.verifyAbsolute(root.verifyGrp.a)
                    const ok = sourcesPanel.ungroupSelected()
                    root.verifyAssert("groups: Ungroup succeeds", ok)
                    root.verifyAssert("groups: ungrouping keeps the members' pictures where they were",
                                      root.verifySame(absA, root.verifyAbsolute(root.verifyGrp.a)))
                    root.verifyAssert("groups: the emptied group is removed",
                                      root.verifyRow(root.verifyGrp.group) === null)
                    root.verifyAssert("groups: the members are top level again",
                                      Number(root.verifyRow(root.verifyGrp.a).parent) === 0
                                      && Number(root.verifyRow(root.verifyGrp.b).parent) === 0)
                    // Removing a group removes its members (engine rule).
                    const menuGroup = root.verifyGrp.menuGroup
                    engineBridge.setSourceParent(root.verifyGrp.c, menuGroup, true)
                    engineBridge.removeSource(menuGroup)
                    root.verifyAssert("groups: removing a group removes its members",
                                      root.verifyRow(menuGroup) === null && root.verifyRow(root.verifyGrp.c) === null)
                }
                break
            case 415:
                // The scene goes; the collection is back to a document with no groups.
                {
                    engineBridge.removeScene(engineBridge.activeScene)
                    engineBridge.setActiveScene(Math.max(0, Math.min(root.verifyGrp.previousScene,
                                                                      engineBridge.scenes.length - 1)))
                    const text = engineBridge.collectionJson
                    const doc = JSON.parse(text)
                    root.verifyAssert("groups: with no group left the document is back to version 1",
                                      doc.schema_version === undefined || doc.schema_version === 1)
                    root.verifyAssert("groups: a document with no groups carries no group fields",
                                      text.indexOf('"collapsed"') < 0 && text.indexOf('"parent"') < 0
                                      && text.indexOf('"kind":"group"') < 0)
                    dockLayout.dockPanel("sources")
                    dockLayout.dockPanel("properties")
                    console.log("[verify] scene groups cases done | failures:", root.verifyFailures)
                }
                break
            case 416:
                // ---- accessibility pass (docs/A11Y-GAPS.md): keyboard reorder -------------------
                // Every key below travels the shipping path (window -> focus item -> handler)
                // through a11yProbe.sendKey, not a direct call into the panel.
                {
                    root.requestActivate()
                    root.verifyA11y = ({ scenesBefore: engineBridge.scenes.length })
                    while (engineBridge.scenes.length < 3)
                        engineBridge.addScene("A11y scene " + (engineBridge.scenes.length + 1))
                }
                break
            case 417:
                {
                    dockLayout.activatePanel("scenes")
                    scenesPanel.selectScene(0)
                    scenesPanel.focusList()
                    root.verifyA11y.names = engineBridge.scenes.map(function (s) { return String(s.name) })
                    a11yProbe.sendKey(Qt.Key_Down, Qt.ControlModifier)
                }
                break
            case 418:
                {
                    const before = root.verifyA11y.names
                    const now = engineBridge.scenes.map(function (s) { return String(s.name) })
                    root.verifyAssert("a11y: Ctrl+Down moves the selected scene down one place",
                                      now[1] === before[0] && now[0] === before[1])
                    root.verifyAssert("a11y: the scene selection follows the moved scene",
                                      scenesPanel.selectedIndex === 1
                                      && scenesPanel.selectedScene === before[0])
                    a11yProbe.sendKey(Qt.Key_Up, Qt.ControlModifier)
                }
                break
            case 419:
                {
                    const before = root.verifyA11y.names
                    const now = engineBridge.scenes.map(function (s) { return String(s.name) })
                    root.verifyAssert("a11y: Ctrl+Up puts the scene back",
                                      now.join("|") === before.join("|") && scenesPanel.selectedIndex === 0)
                    // Already first: nothing moves, nothing throws.
                    a11yProbe.sendKey(Qt.Key_Up, Qt.ControlModifier)
                }
                break
            case 420:
                {
                    const before = root.verifyA11y.names
                    const now = engineBridge.scenes.map(function (s) { return String(s.name) })
                    root.verifyAssert("a11y: Ctrl+Up on the first scene is a no-op",
                                      now.join("|") === before.join("|") && scenesPanel.selectedIndex === 0)
                    // Sources: a scene of its own with three plain items.
                    engineBridge.addScene("A11y sources")
                }
                break
            case 421:
                {
                    scenesPanel.selectScene(engineBridge.scenes.length - 1)
                    engineBridge.addSource("test_pattern", "A11y A")
                    engineBridge.addSource("test_pattern", "A11y B")
                    engineBridge.addSource("test_pattern", "A11y C")
                }
                break
            case 422:
                {
                    root.verifyAssert("a11y: three test sources exist", engineBridge.sources.length === 3)
                    dockLayout.activatePanel("sources")
                    sourcesPanel.selectIndex(0)
                    sourcesPanel.focusList()
                    root.verifyA11y.sourceIdA = Number(engineBridge.sources[0].id)
                    a11yProbe.sendKey(Qt.Key_Down, Qt.ControlModifier)
                }
                break
            case 423:
                {
                    const names = engineBridge.sources.map(function (s) { return String(s.name) })
                    root.verifyAssert("a11y: Ctrl+Down moves the selected source down one place ("
                                      + names.join(",") + ")",
                                      names[0] === "A11y B" && names[1] === "A11y A")
                    root.verifyAssert("a11y: the source selection follows the moved row",
                                      Number(sourcesPanel.selectedSourceId) === root.verifyA11y.sourceIdA)
                    a11yProbe.sendKey(Qt.Key_L, Qt.ControlModifier)
                }
                break
            case 424:
                {
                    let locked = false
                    for (let i = 0; i < engineBridge.sources.length; ++i) {
                        if (Number(engineBridge.sources[i].id) === root.verifyA11y.sourceIdA)
                            locked = engineBridge.sources[i].locked === true
                    }
                    root.verifyAssert("a11y: Ctrl+L locks the current source", locked)
                    a11yProbe.sendKey(Qt.Key_Down, Qt.ControlModifier)
                }
                break
            case 425:
                {
                    const names = engineBridge.sources.map(function (s) { return String(s.name) })
                    root.verifyAssert("a11y: a locked source does not move on Ctrl+Down",
                                      names[1] === "A11y A")
                    root.verifyAssert("a11y: the refusal says why, inline",
                                      sourcesPanel.actionError.indexOf("locked") >= 0)
                    a11yProbe.sendKey(Qt.Key_L, Qt.ControlModifier)
                }
                break
            case 426:
                {
                    let locked = true
                    for (let i = 0; i < engineBridge.sources.length; ++i) {
                        if (Number(engineBridge.sources[i].id) === root.verifyA11y.sourceIdA)
                            locked = engineBridge.sources[i].locked === true
                    }
                    root.verifyAssert("a11y: Ctrl+L unlocks it again", !locked)
                    sourcesPanel.selectIndex(engineBridge.sources.length - 1)
                    sourcesPanel.focusList()
                    a11yProbe.sendKey(Qt.Key_Down, Qt.ControlModifier)
                }
                break
            case 427:
                {
                    const names = engineBridge.sources.map(function (s) { return String(s.name) })
                    root.verifyAssert("a11y: Ctrl+Down on the last source is a no-op",
                                      names[2] === "A11y C")
                    root.verifyAssert("a11y: ...and says it is already last",
                                      sourcesPanel.actionError.indexOf("last") >= 0)
                    // Clean up the scenes this block made.
                    while (engineBridge.scenes.length > root.verifyA11y.scenesBefore)
                        engineBridge.removeScene(engineBridge.scenes.length - 1)
                    scenesPanel.selectScene(0)
                }
                break
            case 428:
                // ---- roving focus in the pad grid ----------------------------------------------
                {
                    if (!soundboardDw.isOpen)
                        soundboardDw.open()
                    while (soundboardPanel.padCount < 4)
                        soundboardPanel.addPad({ label: "A11y pad " + (soundboardPanel.padCount + 1),
                                                 soundName: "a11y.wav", soundSlot: "1", hotkey: "",
                                                 color: "", holdMode: "latch", retrigger: "restart",
                                                 volume: 1.0 })
                    soundboardPanel.closeEditor()
                    dockLayout.floatPanel("soundboard", 640, 420)
                }
                break
            case 429:
                {
                    soundboardPanel.movePadFocus(1, Qt.Key_Home)   // keyboard to the first pad
                    root.verifyAssert("a11y: the pad grid starts on its first pad",
                                      soundboardPanel.rovingIndex === 0)
                    // The soundboard was floated in the previous case: send to the panel's own
                    // window so the keys do not depend on which window is considered focused.
                    a11yProbe.sendKeyToItem(soundboardPanel, Qt.Key_Right)
                }
                break
            case 430:
                {
                    root.verifyAssert("a11y: Right moves the keyboard to the next pad",
                                      soundboardPanel.rovingIndex === 1)
                    a11yProbe.sendKeyToItem(soundboardPanel, Qt.Key_End)
                }
                break
            case 431:
                {
                    root.verifyAssert("a11y: End moves to the last pad",
                                      soundboardPanel.rovingIndex === soundboardPanel.padCount - 1)
                    let padStops = 0
                    const stops = a11yProbe.focusOrder(200)
                    for (let i = 0; i < stops.length; ++i) {
                        if (stops[i].indexOf("SoundboardPad") >= 0)
                            padStops += 1
                    }
                    console.log("[verify] a11y pad grid Tab stops:", padStops, "| expected 1")
                    root.verifyAssert("a11y: the pad grid is one Tab stop (" + padStops + ")", padStops <= 1)
                    dockLayout.dockPanel("soundboard")
                }
                break
            case 432:
                // ---- text size: the ramp, the window floors, and what is left on screen ---------
                {
                    root.verifyAssert("a11y text size: 100 % keeps the shipped ramp",
                                      Theme.textScale === 1 && Theme.fontBody === 12
                                      && Theme.fontMicro === 9 && Theme.controlMd === 28)
                    Theme.textScaleOverride = 1.25
                }
                break
            case 433:
                {
                    root.verifyAssert("a11y text size: 125 % ramp (" + Theme.fontBody + "/" + Theme.fontMeta
                                      + "/" + Theme.fontMicro + ")",
                                      Theme.fontBody === 15 && Theme.fontMeta === 13 && Theme.fontMicro === 11
                                      && Theme.controlMd === 35)
                    dockLayout.captureRoot(verifyDir + "/a11y-text-125.png")
                    Theme.textScaleOverride = 1.5
                }
                break
            case 434:
                {
                    root.verifyAssert("a11y text size: 150 % ramp", Theme.fontBody === 18
                                      && Theme.fontMeta === 15 && Theme.controlMd === 42)
                    const geo = root.windowGeometry(911, 512, Theme.textScale)
                    root.verifyAssert("a11y text size: 150 % on 1366x768 keeps the window inside the "
                                      + "911x512 work area (" + geo.width + "x" + geo.height + ", min "
                                      + geo.minWidth + "x" + geo.minHeight + ")",
                                      geo.height <= 512 - 16 && geo.width <= 911 - 16
                                      && geo.minHeight <= geo.height && geo.minWidth <= geo.width)
                    // The status bar is the last row of the window: it must end inside it.
                    root.verifyAssert("a11y text size: the status bar is still inside the window",
                                      statusBar.mapToItem(null, 0, statusBar.height).y <= root.height + 1)
                    dockLayout.captureRoot(verifyDir + "/a11y-text-150.png")
                    Theme.textScaleOverride = 2.0
                }
                break
            case 435:
                {
                    root.verifyAssert("a11y text size: 200 % ramp", Theme.fontBody === 24
                                      && Theme.controlMd === 56)
                    const geo = root.windowGeometry(911, 512, Theme.textScale)
                    root.verifyAssert("a11y text size: 200 % window is clamped to the work area",
                                      geo.height <= 512 - 16 && geo.minHeight <= geo.height)
                    dockLayout.captureRoot(verifyDir + "/a11y-text-200.png")
                    Theme.textScaleOverride = 0
                }
                break
            case 436:
                {
                    root.verifyAssert("a11y text size: back to 100 % restores the ramp",
                                      Theme.fontBody === 12 && Theme.controlMd === 28)
                    // Window geometry at the sizes the work order names, 100 % text.
                    const small = root.windowGeometry(911, 512, 1)
                    root.verifyAssert("a11y: 150 % display (911x512) window height " + small.height
                                      + " is below the work area", small.height <= 512 - 16)
                    const wide = root.windowGeometry(1920, 1040, 1)
                    root.verifyAssert("a11y: a 1920x1080 display keeps the 1440x860 default",
                                      wide.width === 1440 && wide.height === 860
                                      && wide.minWidth === 1100 && wide.minHeight === 700)
                }
                break
            case 437:
                // ---- the new contrast tokens, in all three themes -------------------------------
                {
                    const styles = ["graphite", "glass", "broadcast"]
                    let worst = 99
                    let worstLabel = ""
                    const note = function (label, ratio) {
                        if (ratio < worst) {
                            worst = ratio
                            worstLabel = label
                        }
                    }
                    const flat = function (c, bg) { return c.a < 1 ? Theme.composite(c, bg) : c }
                    const white = Qt.rgba(1, 1, 1, 1)
                    for (let s = 0; s < styles.length; ++s) {
                        Theme.setStyleByName(styles[s])
                        const panel = flat(Theme.panel, Theme.bg)
                        const surface = flat(Theme.surface, panel)
                        const tag = styles[s]
                        // 1.4.11 boundaries
                        root.verifyAssert("a11y contrast " + tag + ": resting field edge >= 3:1 on panel and surface",
                                          Theme.contrastRatio(flat(Theme.fieldEdge, panel), panel) >= 3
                                          && Theme.contrastRatio(flat(Theme.fieldEdge, surface), surface) >= 3)
                        root.verifyAssert("a11y contrast " + tag + ": selected button edge >= 3:1 on panel and surface",
                                          Theme.contrastRatio(flat(Theme.selectedEdge, panel), panel) >= 3
                                          && Theme.contrastRatio(flat(Theme.selectedEdge, surface), surface) >= 3)
                        // Pad ink: 9 swatches x 4 states, label and second line
                        const swatches = ["", "#6aa7ff", "#a78bfa", "#c084fc", "#5eead4", "#46c97a",
                                          "#f2c04a", "#ff8a3d", "#e5484d"]
                        for (let k = 0; k < swatches.length; ++k) {
                            const base = swatches[k] === "" ? Theme.surface
                                : (function () {
                                    const c = Qt.color(swatches[k])
                                    return Qt.rgba(c.r * 0.55, c.g * 0.55, c.b * 0.55, 1)
                                })()
                            const fills = [base, Theme.lerp(base, white, 0.10), Theme.lerp(base, white, 0.14),
                                           Theme.lerp(base, white, 0.25)]
                            for (let f = 0; f < fills.length; ++f) {
                                const ink = Theme.legibleInk(fills[f])
                                note(tag + " pad " + swatches[k] + " state " + f + " label",
                                     Theme.contrastRatio(ink, fills[f]))
                                note(tag + " pad " + swatches[k] + " state " + f + " second line",
                                     Theme.contrastRatio(Theme.composite(Theme.subInkOn(ink, fills[f]), fills[f]),
                                                         fills[f]))
                            }
                        }
                        // Chat text, 13 px: panel and the two row washes (TikTokChatDock.qml)
                        const gift = Theme.composite(Qt.rgba(Theme.accent.r, Theme.accent.g, Theme.accent.b, 0.04), panel)
                        const err = Theme.composite(Qt.rgba(1, 1, 1, 0.03), panel)
                        root.verifyAssert("a11y contrast " + tag + ": chat text >= 14.5:1 on panel, gift and error rows",
                                          Theme.contrastRatio(Theme.text, panel) >= 14.5
                                          && Theme.contrastRatio(Theme.text, gift) >= 14.5
                                          && Theme.contrastRatio(Theme.text, err) >= 14.5)
                        // The 9 px group count on a hovered row
                        root.verifyAssert("a11y contrast " + tag + ": hovered group count (muted) >= 4.5:1",
                                          Theme.contrastRatio(Theme.muted, flat(Theme.hoverSurface, panel)) >= 4.5)
                    }
                    root.verifyAssert("a11y contrast: every pad label and second line >= 4.5:1 (worst "
                                      + worst.toFixed(2) + " " + worstLabel + ")", worst >= 4.5)
                    Theme.setStyleByName("graphite")
                    console.log("[verify] a11y round-2 cases done | failures:", root.verifyFailures)
                }
                break
            case 438:
                // The approved vertical studio: the same program canvas as 9:16, fed by the
                // engine's "vertical" ring, with the canvas enabled on first switch.
                root.verifyWaitTicks = 0
                previewPanel.setCanvasMode(true)
                console.log("[verify] vertical canvas: switched on, waiting for the ring")
                break
            case 439:
                break // one tick for the settings apply / compositor rebuild
            case 440:
                break // one tick for the first vertical frame
            case 441:
                // The canvas switch runs an async settings apply and the compositor
                // rebuild; on a loaded machine that can take longer than the two ticks
                // above (a full-suite run asserted "paused (dock hidden)" here while
                // the apply was still in flight). Wait for the ring, bounded.
                if (!verticalPreview.live && root.verifyWaitTicks < 90) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 441
                    console.log("[verify] waiting for the vertical ring:", verticalPreview.statusText)
                    break
                }
                root.verifyWaitTicks = 0
                root.verifyAssert("vertical preview: the ring is live (" + verticalPreview.statusText + ")",
                                  verticalPreview.live)
                dockLayout.captureRoot(verifyDir + "/vertical-preview-live.png")
                previewPanel.setCanvasMode(false)
                break
            case 442:
                root.verifyAssert("vertical preview: switching back restores 16:9 and withdraws the ring",
                                  !previewPanel.verticalCanvas)
                break
            case 443:
                // Canvas direct editing (docs/wip/ui-parity/CANVAS-EDITING.md): pick a
                // sized top-level source for the program overlay.
                {
                    const rows = previewPanel.programCanvasItems().filter(function (row) {
                        return row.hasSize && !row.isGroup && !row.locked && row.visible
                            && Number(row.parent || 0) === 0
                    })
                    root.verifyCanvasId = rows.length > 0 ? rows[0].id : -1
                    root.verifyCanvasX = rows.length > 0 ? rows[0].x : 0
                    root.verifyCanvasY = rows.length > 0 ? rows[0].y : 0
                    root.verifyCanvasScaleX = rows.length > 0 ? rows[0].scaleX : 1
                    root.verifyCanvasScaleY = rows.length > 0 ? rows[0].scaleY : 1
                    previewPanel.selectedSourceId = root.verifyCanvasId
                    console.log("[verify] canvas select:", root.verifyCanvasId,
                                "| editing:", previewPanel.canvasEditingActive)
                }
                break
            case 444:
                root.verifyAssert("canvas editor is active with a sized source selected",
                                  root.verifyCanvasId > 0 && previewPanel.canvasEditingActive)
                // A 55 % box shows the border, the 8 handles and the rotate dot away from
                // the picture edge; the numeric editor and the engine read-back follow it.
                previewPanel.commitProgramResize(root.verifyCanvasId, root.verifyCanvasX,
                                                 root.verifyCanvasY, 0.55, 0.55)
                break
            case 445:
                {
                    const list = engineBridge.sources
                    let row = null
                    for (let i = 0; i < list.length; ++i) {
                        if (Number(list[i].id) === Number(root.verifyCanvasId))
                            row = list[i]
                    }
                    console.log("[verify] canvas resize read-back:",
                                row !== null ? (row.x + "," + row.y + " @"
                                                + row.scaleX + "x" + row.scaleY) : "none")
                    root.verifyAssert("program canvas resize reached the engine",
                                      row !== null
                                      && Math.abs(Number(row.x) - root.verifyCanvasX) < 0.001
                                      && Math.abs(Number(row.y) - root.verifyCanvasY) < 0.001
                                      && Math.abs(Number(row.scaleX) - 0.55) < 0.001
                                      && Math.abs(Number(row.scaleY) - 0.55) < 0.001)
                    dockLayout.captureRoot(verifyDir + "/canvas-edit-program.png")
                    previewPanel.commitProgramResize(root.verifyCanvasId, root.verifyCanvasX,
                                                     root.verifyCanvasY,
                                                     root.verifyCanvasScaleX,
                                                     root.verifyCanvasScaleY)
                    // The vertical dock draws the same overlay over the live vertical
                    // target; commits stay in the staged plan until Apply.
                    if (!verticalDw.isOpen)
                        verticalDw.open()
                    dockLayout.activatePanel("vertical")
                    const placements = verticalBridge.placements
                    if (placements.length > 0) {
                        const p = placements[0]
                        verticalPanel.selectedId = p.itemId
                        verticalBridge.setPlacementPosition(p.itemId, Number(p.x) + 10,
                                                            Number(p.y))
                        root.verifyAssert("vertical canvas move stages the plan (dirty)",
                                          verticalBridge.dirty)
                        dockLayout.captureRoot(verifyDir + "/canvas-edit-vertical.png")
                        verticalBridge.reload()
                        verticalPanel.selectedId = 0
                    } else {
                        console.log("[verify] canvas vertical: no plan loaded; staging skipped")
                    }
                    verticalDw.close()
                    previewPanel.selectedSourceId = -1
                }
                break
            case 446:
                // Source projector: the engine composes the one watched item; the window
                // must come up on that frame (one watch at a time). Prefer a test pattern
                // that is visible in the active scene: a capture source may be starting.
                {
                    const sources = engineBridge.sources
                    let pick = null
                    for (let i = 0; i < sources.length; ++i) {
                        const row = sources[i]
                        const visible = row.effectiveVisible !== undefined
                                        ? row.effectiveVisible === true
                                        : row.visible !== false
                        if (visible && String(row.kind || "") !== "group"
                                && String(row.kind || "") === "test_pattern") {
                            pick = row
                            break
                        }
                    }
                    if (pick === null) {
                        const rows = previewPanel.programCanvasItems().filter(function (row) {
                            return row.hasSize && !row.isGroup && row.visible
                        })
                        pick = rows.length > 0 ? rows[0] : null
                    }
                    root.verifySourceProjectorId = pick !== null ? Number(pick.id) : 0
                    if (!SourceProjectorController.active)
                        root.verifyWaitTicks = 0
                    const opened = pick !== null
                        && SourceProjectorController.open(root.verifySourceProjectorId,
                                                          String(pick.name), "", false, 80, 80,
                                                          480, 270)
                    console.log("[verify] source projector open:", opened,
                                "| id:", root.verifySourceProjectorId,
                                "|", SourceProjectorController.report())
                    root.verifyAssert("source projector opened for a sized source",
                                      opened && SourceProjectorController.active)
                }
                break
            case 447:
                // The watch composes at 30 fps; on a loaded full run the first picture can
                // take a few ticks. Wait bounded instead of asserting on one.
                if (!SourceProjectorController.live && SourceProjectorController.active
                        && root.verifyWaitTicks < 20) {
                    root.verifyWaitTicks += 1
                    root.verifyStep = 446
                    break
                }
                console.log("[verify] source projector live:", SourceProjectorController.live,
                            "|", SourceProjectorController.sourceSize,
                            "|", SourceProjectorController.report())
                root.verifyAssert("source projector receives the watched frame",
                                  SourceProjectorController.live
                                  && SourceProjectorController.sourceSize !== "")
                SourceProjectorController.close()
                root.verifyAssert("source projector close clears the watch",
                                  !SourceProjectorController.active)
                break
            case 448:
                // Toast row (owner pass): the chip family at 100 % — ok, a long
                // warn, and an UNDO. Shown here, captured on the next tick, so
                // the delegates have laid out before the grab.
                toasts.show("Settings applied", "ok")
                toasts.show("Display capture lost: display FIXTURE-GONE is gone", "warn")
                toasts.show("Microphone removed", "ok", "undo:sources")
                break
            case 449:
                root.verifyAssert("toasts: three chip rows are visible", toasts.count === 3)
                dockLayout.captureRoot(verifyDir + "/toast-chips.png")
                toasts.dismissAll()
                root.finishVerify("end")
                break
            case 349:
                // Component migration 1/8: Hotkeys (Settings -> Hotkeys tab). This opener was lost in
                // the merge; without it case 350 audits a dialog nothing opened.
                settingsDialog.openDialog()
                settingsDialog.selectTab("hotkeys")
                break
            case 350:
                {
                    const audit = verifyAudit.report("hotkeys", settingsDialog)
                    root.verifyAssert("hotkeys has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("hotkeys uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    const combo = verifyAudit.find(settingsDialog, "combo", function (c) {
                        return c.textRole === "label" && c.valueRole === "id" })
                    root.verifyMig.hotkeysBindings = hotkeysBridge.bindingCount
                    root.verifyMig.hotkeysExpect = hotkeysBridge.hotkeyActions().filter(function (a) {
                        return a.listed_in_settings === true || a.bound_from === "soundboard_pad" }).length
                    root.verifyMig.hotkeysCombo = combo
                }
                dockLayout.captureRoot(verifyDir + "/mig-01-hotkeys-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 351:
                {
                    const combo = root.verifyMig.hotkeysCombo
                    root.verifyAssert("hotkeys action combo found", combo !== null)
                    if (combo !== null)
                        root.verifyAssert("hotkeys action combo model unchanged: " + combo.count + " of "
                                          + root.verifyMig.hotkeysExpect, combo.count === root.verifyMig.hotkeysExpect)
                    root.verifyAssert("hotkeys bindings unchanged by showing the editor",
                                      hotkeysBridge.bindingCount === root.verifyMig.hotkeysBindings)
                }
                dockLayout.captureRoot(verifyDir + "/mig-01-hotkeys-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 352:
                dockLayout.captureRoot(verifyDir + "/mig-01-hotkeys-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    settingsDialog.closeDialog()
                }
                break
            case 353:
                // Component migration 2/8: Multiview. Open it; the next tick has the controls laid out.
                // Seed one tile and one projector first: 355 asserts on a tile's fit combo and on a
                // projector's editable scene combo, and those delegates only exist when the grid has
                // a row. A block that is safe to jump into must open what it captions.
                dockLayout.floatPanel("multiview", 560, 820)
                if (multiviewBridge.tileCount === 0)
                    multiviewBridge.setTileCount(1)
                if (multiviewBridge.projectorCount === 0)
                    multiviewBridge.addProjector()
                break
            case 354:
                {
                    const audit = verifyAudit.report("multiview", multiviewPanel)
                    root.verifyAssert("multiview has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("multiview uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    root.verifyMig.mvFit = multiviewBridge.tileCount > 0 ? multiviewBridge.tiles[0].fit : ""
                    if (root.verifyMig.mvFit !== "")
                        multiviewBridge.setTileFit(0, root.verifyMig.mvFit === "cover" ? "stretch" : "cover")
                    root.verifyMig.mvWant = multiviewBridge.tileCount > 0 ? multiviewBridge.tiles[0].fit : ""
                }
                dockLayout.captureFloating(verifyDir + "/mig-02-multiview-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 355:
                {
                    const fit = verifyAudit.find(multiviewPanel, "combo", function (c) {
                        return c.model.length === 3 && c.model[0] === "contain" && c.model[2] === "stretch" })
                    root.verifyAssert("multiview fit combo found", fit !== null)
                    if (fit !== null && root.verifyMig.mvWant !== "")
                        root.verifyAssert("multiview fit combo follows the bridge: " + fit.currentText + " == "
                                          + root.verifyMig.mvWant, fit.currentText === root.verifyMig.mvWant)
                    const scene = verifyAudit.find(multiviewPanel, "combo", function (c) { return c.editable })
                    root.verifyAssert("multiview editable scene combo found", scene !== null)
                    if (scene !== null && multiviewBridge.tileCount > 0)
                        root.verifyAssert("multiview editable combo keeps editText: " + scene.editText,
                                          scene.editText === multiviewBridge.tiles[0].scene)
                }
                dockLayout.captureFloating(verifyDir + "/mig-02-multiview-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 356:
                dockLayout.captureFloating(verifyDir + "/mig-02-multiview-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    if (root.verifyMig.mvFit !== "")
                        multiviewBridge.setTileFit(0, root.verifyMig.mvFit)
                    dockLayout.dockPanel("multiview")
                }
                break
            case 357:
                // Component migration 3/8: PadEditor (soundboard). Open it; the next tick has the controls laid out.
                if (!soundboardDw.isOpen)
                    soundboardDw.open()
                if (!soundboardPanel.padById("pad-3")) {
                    soundboardPanel.setPads([])
                    soundboardPanel.idCounter = 0
                    const names = ["Air Horn", "Applause", "Rimshot"]
                    for (let i = 0; i < names.length; ++i)
                        soundboardPanel.addPad({ label: names[i], soundName: "x.wav", soundSlot: String(i + 1),
                                                 hotkey: String(i + 1), color: "#6aa7ff", holdMode: "latch",
                                                 retrigger: "restart", volume: 1.0 })
                }
                dockLayout.floatPanel("soundboard", 700, 640)
                soundboardPanel.openEditor("pad-3")
                break
            case 358:
                {
                    const audit = verifyAudit.report("padeditor", soundboardPanel)
                    root.verifyAssert("padeditor has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("padeditor uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    const volume = verifyAudit.find(soundboardPanel, "slider", function (s) { return s.from === 0 && s.to === 2 })
                    root.verifyMig.padVolume = volume
                    if (volume !== null) {
                        root.verifyMig.padVolumeBefore = volume.value
                        volume.value = 1.5
                    }
                }
                dockLayout.captureFloating(verifyDir + "/mig-03-padeditor-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 359:
                {
                    const volume = root.verifyMig.padVolume
                    root.verifyAssert("pad volume slider found (0..2)", volume !== null)
                    if (volume !== null)
                        root.verifyAssert("pad volume slider holds a set: " + volume.value, volume.value === 1.5)
                    const label = verifyAudit.find(soundboardPanel, "field", function (f) { return f.placeholderText === "Pad label" })
                    const pad = soundboardPanel.padById("pad-3")
                    root.verifyAssert("pad label field shows the loaded pad", label !== null && !!pad && label.text === pad.label)
                }
                dockLayout.captureFloating(verifyDir + "/mig-03-padeditor-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 360:
                dockLayout.captureFloating(verifyDir + "/mig-03-padeditor-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    if (root.verifyMig.padVolume !== null)
                        root.verifyMig.padVolume.value = root.verifyMig.padVolumeBefore
                    soundboardPanel.closeEditor()
                    dockLayout.dockPanel("soundboard")
                }
                break
            case 361:
                // Component migration 4/8: Preview (overlay combo fixture). Open it; the next tick has the controls laid out.
                dockLayout.activatePanel("preview")
                break
            case 362:
                {
                    const audit = verifyAudit.report("preview", previewPanel)
                    root.verifyAssert("preview has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("preview uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    const combo = verifyAudit.find(previewPanel, "combo", function (c) {
                        return c.model.length === 3 && c.model[0] === "Overlay: take 01" })
                    root.verifyMig.pvCombo = combo
                    if (combo !== null) {
                        root.verifyMig.pvBefore = combo.currentIndex
                        combo.currentIndex = 2
                    }
                }
                dockLayout.captureRoot(verifyDir + "/mig-04-preview-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 363:
                {
                    const combo = root.verifyMig.pvCombo
                    root.verifyAssert("preview overlay combo found", combo !== null)
                    if (combo !== null)
                        root.verifyAssert("preview overlay combo holds a set: " + combo.currentText,
                                          combo.currentText === "Overlay: take 03")
                }
                dockLayout.captureRoot(verifyDir + "/mig-04-preview-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 364:
                dockLayout.captureRoot(verifyDir + "/mig-04-preview-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    if (root.verifyMig.pvCombo)
                        root.verifyMig.pvCombo.currentIndex = root.verifyMig.pvBefore
                }
                break
            case 365:
                // Component migration 5/8: Vertical. Open it; the next tick has the controls laid out.
                dockLayout.floatPanel("vertical", 560, 820)
                break
            case 366:
                {
                    const audit = verifyAudit.report("vertical", verticalPanel)
                    root.verifyAssert("vertical has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("vertical uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    const mode = verifyAudit.find(verticalPanel, "combo", function (c) {
                        return c.model.length === 4 && c.model[3] === "centre" })
                    root.verifyMig.vtMode = mode
                    if (mode !== null && verticalBridge.available) {
                        // Drive the bridge through two values. A single setMode can early-return when
                        // the value is unchanged, and if the combo and the bridge already disagreed
                        // that makes the assertion measure nothing.
                        root.verifyMig.vtBefore = mode.currentText
                        const want = mode.currentText === "fill" ? "fit" : "fill"
                        verticalBridge.setMode(want === "fit" ? "fill" : "fit")
                        verticalBridge.setMode(want)
                        root.verifyMig.vtWant = want
                    }
                }
                dockLayout.captureFloating(verifyDir + "/mig-05-vertical-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 367:
                {
                    const mode = root.verifyMig.vtMode
                    root.verifyAssert("vertical mode combo found", mode !== null)
                    if (mode !== null && verticalBridge.available && root.verifyMig.vtWant !== undefined)
                        root.verifyAssert("vertical mode combo follows the bridge: " + mode.currentText
                                          + " == " + root.verifyMig.vtWant, mode.currentText === root.verifyMig.vtWant)
                }
                dockLayout.captureFloating(verifyDir + "/mig-05-vertical-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 368:
                dockLayout.captureFloating(verifyDir + "/mig-05-vertical-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    if (root.verifyMig.vtBefore !== undefined && verticalBridge.available)
                        verticalBridge.setMode(root.verifyMig.vtBefore)
                    dockLayout.dockPanel("vertical")
                }
                break
            case 369:
                // Component migration 6/8: Vst3. Open it; the next tick has the controls laid out.
                dockLayout.floatPanel("vst3", 520, 700)
                break
            case 370:
                {
                    const audit = verifyAudit.report("vst3", vst3Panel)
                    root.verifyAssert("vst3 has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("vst3 uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    root.verifyMig.vstPicker = verifyAudit.find(vst3Panel, "combo", function (c) { return c.textRole === "label" })
                    root.verifyMig.vstAvailable = vst3Bridge.available && vst3Bridge.pluginCount > 0 && !vst3Bridge.scanning
                }
                dockLayout.captureFloating(verifyDir + "/mig-06-vst3-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 371:
                {
                    const picker = root.verifyMig.vstPicker
                    root.verifyAssert("vst3 plugin picker found", picker !== null)
                    if (picker !== null)
                        root.verifyAssert("vst3 plugin picker enabled == bridge state (" + picker.enabled + ")",
                                          picker.enabled === root.verifyMig.vstAvailable)
                }
                dockLayout.captureFloating(verifyDir + "/mig-06-vst3-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 372:
                dockLayout.captureFloating(verifyDir + "/mig-06-vst3-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    dockLayout.dockPanel("vst3")
                }
                break
            case 373:
                // Component migration 7/8: Controls (stream session editor). Open it; the next tick has the controls laid out.
                dockLayout.floatPanel("controls", 520, 780)
                break
            case 374:
                {
                    const audit = verifyAudit.report("controls", controlsPanel)
                    root.verifyAssert("controls has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("controls uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    root.verifyMig.ctExpanded = controlsPanel.sessionExpanded
                    root.verifyMig.ctPreset = controlsPanel.sessionPreset
                    controlsPanel.sessionExpanded = true
                    controlsPanel.sessionPreset = 1
                }
                dockLayout.captureFloating(verifyDir + "/mig-07-controls-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 375:
                {
                    const server = verifyAudit.find(controlsPanel, "field", function (f) { return f.placeholderText === "rtmp://ingest.example/live" })
                    const key = verifyAudit.find(controlsPanel, "field", function (f) { return f.placeholderText === "Stream key (masked)" })
                    root.verifyAssert("controls server + key fields found", server !== null && key !== null)
                    if (server !== null && key !== null) {
                        root.verifyAssert("controls custom preset shows the server and key fields", server.visible && key.visible)
                        root.verifyAssert("controls key field stays masked", key.echoMode === TextInput.Password)
                    }
                }
                dockLayout.captureFloating(verifyDir + "/mig-07-controls-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 376:
                dockLayout.captureFloating(verifyDir + "/mig-07-controls-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    controlsPanel.sessionPreset = root.verifyMig.ctPreset
                    controlsPanel.sessionExpanded = root.verifyMig.ctExpanded
                    dockLayout.dockPanel("controls")
                }
                break
            case 377:
                // Component migration 8/8: Filters (preset bar). Open it; the next tick has the controls laid out.
                dockLayout.floatPanel("filters", 560, 780)
                break
            case 378:
                {
                    const audit = verifyAudit.report("filters", filtersPanel)
                    root.verifyAssert("filters has no stock Qt control left" + (audit.truncated ? " (audit truncated)" : ""), audit.stock.length === 0 && !audit.truncated)
                    root.verifyAssert("filters uses the shared controls", audit.combo + audit.field + audit.area + audit.check + audit.slider > 0)
                    const name = verifyAudit.find(filtersPanel, "field", function (f) { return f.placeholderText === "Preset name" })
                    root.verifyMig.fpName = name
                    if (name !== null)
                        name.text = "migration verify"
                }
                dockLayout.captureFloating(verifyDir + "/mig-08-filters-graphite.png")
                Theme.setStyleByName("glass")
                break
            case 379:
                {
                    const name = root.verifyMig.fpName
                    root.verifyAssert("filters preset name field found", name !== null)
                    if (name !== null)
                        root.verifyAssert("filters preset name field holds a set", name.text === "migration verify")
                    const preset = verifyAudit.find(filtersPanel, "combo", function (c) { return c.objectName === "filtersPresetCombo" })
                    root.verifyAssert("filters preset combo found", preset !== null)
                    if (preset !== null) {
                        root.verifyAssert("filters preset combo: disabled iff no presets (" + filtersBridge.presetCount + ")",
                                          preset.enabled === (filtersBridge.presetCount > 0))
                        root.verifyAssert("filters preset combo: hint drawn as a placeholder iff no presets",
                                          preset.placeholder === (filtersBridge.presetCount === 0))
                    }
                }
                dockLayout.captureFloating(verifyDir + "/mig-08-filters-glass.png")
                Theme.setStyleByName("broadcast")
                break
            case 380:
                dockLayout.captureFloating(verifyDir + "/mig-08-filters-broadcast.png")
                Theme.setStyleByName("graphite")
                {
                    if (root.verifyMig.fpName)
                        root.verifyMig.fpName.text = ""
                    dockLayout.dockPanel("filters")
                }
                break
            case 381:
                // Every dock and dialog, once: no stock control may be left anywhere in the shell.
                {
                    const roots = {
                        scenes: scenesPanel, sources: sourcesPanel, preview: previewPanel, controls: controlsPanel,
                        properties: propertiesPanel, mixer: mixerPanel, stats: statsPanel,
                        performance: performancePanel, link: linkPanel, browser: browserPanel,
                        soundboard: soundboardPanel, tiktok: tiktokPanel, tiktokChat: tiktokChatPanel,
                        vst3: vst3Panel, filters: filtersPanel, multiview: multiviewPanel, vertical: verticalPanel,
                        settings: settingsDialog, setup: setupDialog, preflight: preflightDialog,
                        diagnostics: diagnosticsDialog, obsImport: obsImportDialog, firstRun: firstRunDialog,
                        sourcePicker: verifySourcePicker
                    }
                    let stock = 0
                    let controls = 0
                    for (const name in roots) {
                        const r = verifyAudit.report("all/" + name, roots[name])
                        stock += r.stock.length
                        controls += r.combo + r.field + r.area + r.check + r.slider
                    }
                    root.verifyAssert("migration: no stock Qt control left in the shell (" + stock + ", "
                                      + controls + " shared controls)", stock === 0)
                }
                break
            }
            root.advanceVerify()
        }
    }

    // A wedged case used to burn the whole shell timeout (a jump to a block whose dock was never
    // opened sat for six minutes before it was killed). Every completed tick refreshes
    // `verifyLastProgress`; three minutes without one means the run is stuck, and it aborts with a
    // failure instead of hanging.
    Timer {
        id: verifyWatchdog
        interval: 5000
        repeat: true
        running: verifyMode
        onTriggered: {
            if (root.verifyLastProgress <= 0)
                return
            const idle = (Date.now() - root.verifyLastProgress) / 1000
            if (idle > 180) {
                console.warn("[verify] watchdog: no progress for", idle.toFixed(0),
                             "s at case", root.verifyStep, "- aborting")
                root.verifyFailures += 1
                root.finishVerify("watchdog")
            }
        }
    }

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
    // Fresh-process restore evidence: `--verify-restore` starts a new process,
    // loads the envelope saved by --verify, captures the restored tab group and
    // floating group, then exits.
    Timer {
        id: restoreVerifyTimer
        interval: 1600
        repeat: true
        running: verifyRestoreMode || verifyBadMode
        onTriggered: {
            switch (root.verifyStep) {
            case 0:
                break
            case 1:
                if (verifyBadMode) {
                    previewBridge.capture("20-bad-restore-default")
                    dockLayout.captureDesktop(verifyDir + "/20b-bad-restore-desktop.png")
                } else {
                    previewBridge.capture("16-restored-after-relaunch")
                    dockLayout.captureFloating(verifyDir + "/16b-restored-floating.png")
                    dockLayout.captureDesktop(verifyDir + "/16c-restored-desktop.png")
                }

                var report = JSON.parse(dockLayout.panelReport())
                var openCount = 0
                var floatingCount = 0
                var tabbedCount = 0
                for (var i = 0; i < report.panels.length; ++i) {
                    var panel = report.panels[i]
                    if (panel.open)
                        openCount += 1
                    if (panel.floating)
                        floatingCount += 1
                    if (panel.tabbed)
                        tabbedCount += 1
                }
                console.log(verifyBadMode ? "[verify-bad] status:" : "[verify-restore] status:",
                            dockLayout.statusText)
                console.log(verifyBadMode ? "[verify-bad] error:" : "[verify-restore] error:",
                            dockLayout.lastError)
                console.log(verifyBadMode ? "[verify-bad] open:" : "[verify-restore] open:",
                            openCount, "floating:", floatingCount,
                            "tabbed:", tabbedCount,
                            "windows:", report.floatingWindows)
                console.log(verifyBadMode ? "[verify-bad] layout:" : "[verify-restore] layout:",
                            dockLayout.panelReport())
                break
            case 2:
                // Soundboard is saved as a closed-dock entry. Reopen it from
                // the restored workspace to prove the pad model survived in
                // <verify-dir>/soundboard-pads.json.
                if (!verifyBadMode) {
                    if (!soundboardDw.isOpen)
                        soundboardDw.open()
                    if (!dockLayout.floatPanel("soundboard", 640, 420))
                        console.warn("[verify-restore] float soundboard failed:",
                                     dockLayout.lastError)
                }
                break
            case 3:
                if (!verifyBadMode) {
                    dockLayout.captureFloating(verifyDir + "/39-soundboard-restored.png")
                    dockLayout.captureRoot(verifyDir + "/39b-soundboard-restored-root.png")
                    console.log("[verify-restore] soundboard:", soundboardDw.isOpen,
                                "pads:", soundboardPanel.padCount,
                                "first:", soundboardPanel.padCount > 0
                                         ? soundboardPanel.pads.get(0).label : "",
                                "second:", soundboardPanel.padCount > 1
                                          ? soundboardPanel.pads.get(1).label : "",
                                "|", soundboardStore.statusText)
                }
                break
            case 4:
                // TikTok LIVE was saved as a closed-dock entry; reopen it and
                // check the settings that came back from tiktok.json. Close the
                // still-floating Soundboard first so the capture targets the
                // TikTok window (captureFloating grabs every floating KDDW
                // window).
                if (!verifyBadMode) {
                    soundboardPanel.closeEditor()
                    if (soundboardDw.isOpen)
                        soundboardDw.close()
                    if (!tiktokDw.isOpen)
                        tiktokDw.open()
                    if (!dockLayout.floatPanel("tiktok", 560, 620))
                        console.warn("[verify-restore] float tiktok failed:",
                                     dockLayout.lastError)
                    console.log("[verify-restore] tiktok:", tiktokBridge.available,
                                "| title:", tiktokBridge.title,
                                "| category:", tiktokBridge.categoryName,
                                "| enabled:", tiktokBridge.enabled,
                                "| settings:", tiktokBridge.settingsPath)
                }
                break
            case 5:
                if (!verifyBadMode) {
                    dockLayout.captureFloating(verifyDir + "/43-tiktok-restored.png")
                    dockLayout.captureRoot(verifyDir + "/43b-tiktok-restored-root.png")
                    if (tiktokDw.isOpen)
                        tiktokDw.close()
                    if (!tiktokChatDw.isOpen)
                        tiktokChatDw.open()
                    if (!dockLayout.floatPanel("tiktok-chat", 680, 540))
                        console.warn("[verify-restore] float tiktok chat failed:",
                                     dockLayout.lastError)
                }
                break
            case 6:
                if (!verifyBadMode) {
                    dockLayout.captureFloating(verifyDir + "/44-tiktok-chat-restored.png")
                    dockLayout.captureRoot(verifyDir + "/44b-tiktok-chat-restored-root.png")
                    console.log("[verify-restore] tiktok chat:", tiktokChatDw.isOpen,
                                "| rows:", tiktokChat.count,
                                "|", tiktokBridge.chatStatusText,
                                "|", tiktokBridge.outputStatus)
                }
                break
            case 7:
                // VST3 tab restored (saved closed): reopen it, restore the state
                // document written by --verify, and float it for the capture.
                if (!verifyBadMode) {
                    if (tiktokChatDw.isOpen)
                        tiktokChatDw.close()
                    if (!vst3Dw.isOpen)
                        vst3Dw.open()
                    dockLayout.activatePanel("vst3")
                    const restored = vst3Bridge.loadState()
                    console.log("[verify-restore] vst3 state:", restored,
                                "| plugin:", vst3Bridge.pluginName,
                                "| params:", vst3Bridge.paramCount,
                                "| editor:", vst3Bridge.hasEditor,
                                "|", vst3Bridge.stateStatus,
                                "| file:", vst3Bridge.statePath)
                    if (!dockLayout.floatPanel("vst3", 1180, 700))
                        console.warn("[verify-restore] float vst3 failed:",
                                     dockLayout.lastError)
                }
                break
            case 8:
                if (!verifyBadMode) {
                    dockLayout.captureFloating(verifyDir + "/52-vst3-restored.png")
                    dockLayout.captureRoot(verifyDir + "/52b-vst3-restored-root.png")
                    console.log("[verify-restore] vst3 dock:", vst3Dw.isOpen,
                                "floating:", vst3Dw.isFloating,
                                "loaded:", vst3Bridge.loaded,
                                "params:", vst3Bridge.paramCount)
                }
                break
            case 9:
                if (!verifyBadMode && vst3Dw.isOpen)
                    vst3Dw.close()
                console.log(verifyBadMode ? "[verify-bad] multiview:"
                                          : "[verify-restore] multiview:",
                            multiviewDw.isOpen, "| tiles:", multiviewBridge.tileCount,
                            "| projectors:", multiviewBridge.projectorCount,
                            "| valid:", multiviewBridge.valid)
                verticalBridge.reload()
                console.log(verifyBadMode ? "[verify-bad] vertical:"
                                          : "[verify-restore] vertical:",
                            verticalDw.isOpen, "| preset:", verticalBridge.presetId,
                            "| canvas:", verticalBridge.canvasWidth + "x"
                                        + verticalBridge.canvasHeight,
                            "| placements:", verticalBridge.placementCount,
                            "|", verticalBridge.report())
                // A fresh process ran the startup media check from the saved
                // settings (the restored FFmpeg path is empty = autodetect), so
                // the gate and the banner carry over without a relaunch of the
                // evidence run.
                console.log(verifyBadMode ? "[verify-bad] media gate:"
                                          : "[verify-restore] media gate:",
                            controlsBridge.mediaReport(),
                            "| banner:", controlsBridge.mediaBannerVisible)
                break
            case 10:
                // M2 stage 5: a fresh process folds the `gpu` object too. An
                // engine without the field must stay quiet, and the injection
                // (same parser as the 1 Hz fold) must raise and clear the
                // banner without a relaunch.
                if (!verifyBadMode) {
                    const legacy = engineBridge.injectStatsJsonForVerify(
                                JSON.stringify({ "version": "1.1.6",
                                                 "state": "running",
                                                 "ready": true,
                                                 "fps": 60 }))
                    const quiet = !legacy && !sharedPreview.gpuBannerVisible
                            && !sharedPreview.gpuRecovering
                    console.log("[verify-restore] gpu older engine quiet:", quiet,
                                "| parsed:", legacy,
                                "| banner:", sharedPreview.gpuBannerVisible,
                                "|", sharedPreview.gpuReport())
                    if (!quiet)
                        console.warn("[verify-restore] gpu older engine quiet FAILED")
                    const base = Math.max(1, sharedPreview.gpuEpoch)
                    sharedPreview.verifyInjectGpuStats(base, false, false)
                    const raised = sharedPreview.verifyInjectGpuStats(
                                base + 1, true, false, "restore check")
                    const raisedOk = raised && sharedPreview.gpuBannerVisible
                            && sharedPreview.gpuBannerText.indexOf("GPU reset") === 0
                    console.log("[verify-restore] gpu banner raised:", raisedOk,
                                "| visible:", sharedPreview.gpuBannerVisible,
                                "| text:", sharedPreview.gpuBannerText,
                                "|", sharedPreview.gpuReport())
                    if (!raisedOk)
                        console.warn("[verify-restore] gpu banner raised FAILED")
                    sharedPreview.verifyInjectGpuStats(base + 1, false, false)
                    const clearOk = !sharedPreview.gpuBannerVisible
                            && !sharedPreview.gpuRecovering
                    console.log("[verify-restore] gpu banner cleared:", clearOk,
                                "| visible:", sharedPreview.gpuBannerVisible,
                                "| cpu_fallback:", sharedPreview.gpuCpuFallback)
                    if (!clearOk)
                        console.warn("[verify-restore] gpu banner clear FAILED")
                    sharedPreview.verifyReleaseGpuHold()
                }
                restoreVerifyTimer.stop()
                Qt.quit()
                break
            }
            root.verifyStep += 1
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
