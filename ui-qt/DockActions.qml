pragma Singleton
import QtQuick

// Per-dock header actions (docs/mockups/ui-studio-v4.html ".dockh").
//
// The mockup's dock header is ONE 30 px row: kicker left, the dock's own action
// glyphs right, 1 px rule under it. KDDW owns that row (FerrousTitleBar.qml,
// loaded through FerrousViewFactory::titleBarFilename()) and the panels cannot
// reach into it, so a panel registers a Component of its header actions here
// and the title bar instantiates it in its action row:
//
//     Component.onCompleted: DockActions.register("Scenes", addSceneActions)
//     Component.onDestruction: DockActions.unregister("Scenes")
//
// The key is the dock title exactly as Main.qml declares it
// (KDDW.DockWidget { title: "Scenes" }), which is also what FerrousTitleBar
// reads as root.title. Floating duplicates of a dock resolve the same entry.
//
// Singleton via qt_add_qml_module's QT_QML_SINGLETON_TYPE (CMakeLists).
QtObject {
    id: registry

    // key -> Component. Replaced immutably so bindings on `entries` re-evaluate.
    // The mockup's .dockh splits its actions around a `grow` spacer: elements
    // that hug the kicker (the mixer's LUFS/48 kHz chips, the preview's
    // segmented switch) register a LEAD component; right-aligned ones (the
    // clip/Reset chips, "+"/"⌕", "⋯") register the main component.
    property var entries: ({})
    property var leadEntries: ({})

    function register(key, component) {
        if (key === "" || component === null)
            return
        var next = Object.assign({}, registry.entries)
        next[key] = component
        registry.entries = next
    }

    function registerLead(key, component) {
        if (key === "" || component === null)
            return
        var next = Object.assign({}, registry.leadEntries)
        next[key] = component
        registry.leadEntries = next
    }

    function unregister(key) {
        var next = Object.assign({}, registry.entries)
        delete next[key]
        registry.entries = next
    }

    function unregisterLead(key) {
        var next = Object.assign({}, registry.leadEntries)
        delete next[key]
        registry.leadEntries = next
    }

    function componentFor(key) {
        return registry.entries[key] || null
    }

    function leadComponentFor(key) {
        return registry.leadEntries[key] || null
    }

    // Some docks read differently in the mockup's header than in KDDW's title
    // (the Audio dock is titled "Mixer" in Main.qml so saved layouts and the
    // dock menu keep their names, but its `.dockh` says AUDIO). A dock may
    // override just the kicker text without renaming itself.
    property var kickers: ({})

    function registerKicker(key, text) {
        var next = Object.assign({}, registry.kickers)
        next[key] = text
        registry.kickers = next
    }

    function unregisterKicker(key) {
        var next = Object.assign({}, registry.kickers)
        delete next[key]
        registry.kickers = next
    }

    function kickerFor(key) {
        return registry.kickers[key] !== undefined ? registry.kickers[key] : ""
    }
}