pragma Singleton
import QtQuick

// Small command bus for shell actions that the View menu can start but whose
// owner is Main.qml (the report dialog and the clipboard-image command).
//
// ViewMenu is instantiated inside Toolbar.qml, which this lane must not edit, so
// it has no host signal for these two actions. A singleton keeps the dispatch
// explicit and typed instead of reaching through `Window.window` with a dynamic
// lookup. Main.qml listens to both signals; the menu owns no product logic.
QtObject {
    signal reportProblemRequested()
    signal pasteImageRequested()

    function reportProblem() {
        reportProblemRequested()
    }

    function pasteImage() {
        pasteImageRequested()
    }
}
