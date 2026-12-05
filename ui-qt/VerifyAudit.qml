import QtQuick
import QtQuick.Controls

// --verify only: counts the Ferrous form controls under an item and lists any
// stock Qt control (ComboBox, TextField, TextArea, CheckBox, Slider, SpinBox,
// Switch, RadioButton) that is still there. "stock == 0" is the finish line of
// the component migration (docs/UI-REFRESH.md §10.6); the walk never descends
// into a Ferrous control, whose own TextField/Slider is the implementation.
QtObject {
    id: audit

    readonly property var stockPattern:
        /^(QQuick)?(ComboBox|TextField|TextArea|CheckBox|Slider|SpinBox|Switch|RadioButton)(_QMLTYPE_\d+)?\(/

    // The control kind of a Ferrous control, or "" for anything else. Decided by
    // the properties the shared components add, so inline `component Field:
    // FerrousField` types are recognised too.
    function kindOf(o) {
        if (o.dimmed !== undefined)
            return "slider"
        if (o.invalid === undefined)
            return ""
        if (o.placeholder !== undefined && o.popup !== undefined)
            return "combo"
        if (o.bare !== undefined && o.compact !== undefined && o.echoMode !== undefined)
            return "field"
        if (o.bare !== undefined && o.wrapMode !== undefined)
            return "area"
        if (o.checked !== undefined && o.fill === undefined)
            return "check"
        return ""
    }

    // Depth-first walk over declared children, popups and content items. A Ferrous
    // control is reported through onControl(kind, item) and not entered; a stock
    // control through onStock(item). Returns the number of nodes visited.
    //
    // Two guards matter as much as the walk itself:
    //  * `seen` is a Set. An array with indexOf made this quadratic, and a settings
    //    dialog with a hotkey list has enough nodes to block the GUI thread for
    //    minutes (case 350 sat for 185 s until the watchdog killed the run).
    //  * a wall-clock budget. Any tree walk that can run over user data gets a
    //    deadline; on expiry the scan is marked truncated so the assertion reports
    //    it instead of the shell appearing to hang.
    readonly property bool truncated: _truncated
    property bool _truncated: false
    readonly property int timeBudgetMs: 1500

    function walk(root, onControl, onStock) {
        let nodes = 0
        let seen = null
        try { seen = new Set() } catch (e) { seen = null }
        const seenArray = seen === null ? [] : null
        const deadline = Date.now() + audit.timeBudgetMs
        audit._truncated = false
        function already(o) {
            if (seen !== null) {
                if (seen.has(o))
                    return true
                seen.add(o)
                return false
            }
            if (seenArray.indexOf(o) >= 0)
                return true
            seenArray.push(o)
            return false
        }
        function visit(o, depth) {
            if (!o || depth > 60 || nodes > 40000)
                return
            if ((nodes & 255) === 0 && Date.now() > deadline) {
                audit._truncated = true
                return
            }
            if (already(o))
                return
            nodes += 1
            const kind = kindOf(o)
            if (kind !== "") {
                onControl(kind, o)
                return
            }
            if (audit.stockPattern.test(String(o))) {
                onStock(o)
                return
            }
            if (o.data !== undefined) {
                for (let i = 0; i < o.data.length; ++i)
                    visit(o.data[i], depth + 1)
            }
            if (o.contentItem !== undefined && o.contentItem !== null)
                visit(o.contentItem, depth + 1)
        }
        visit(root, 0)
        return nodes
    }

    function scan(root) {
        const result = { combo: 0, field: 0, area: 0, check: 0, slider: 0, stock: [], nodes: 0, truncated: false }
        result.nodes = walk(root,
                            function (kind, o) { result[kind] += 1 },
                            function (o) {
                                result.stock.push(String(o).replace(/\(0x[0-9a-f]+\)$/, "")
                                                  + (o.objectName ? "#" + o.objectName : ""))
                            })
        result.truncated = audit._truncated
        return result
    }

    // First Ferrous control of `kind` under root for which pred(control) is true,
    // or null. Used to read a migrated control back after a model/bridge set.
    function find(root, kind, pred) {
        let hit = null
        walk(root,
             function (k, o) { if (hit === null && k === kind && pred(o)) hit = o },
             function (o) {})
        return hit
    }

    // One log line; returns the scan so the caller can assert on it.
    function report(label, root) {
        const r = scan(root)
        console.log("[verify] migrate", label, "| combo:", r.combo, "| field:", r.field,
                    "| area:", r.area, "| check:", r.check, "| slider:", r.slider,
                    "| stock:", r.stock.length, r.stock.length ? "[" + r.stock.join(", ") + "]" : "",
                    "| nodes:", r.nodes, r.truncated ? "| TRUNCATED (time budget)" : "")
        return r
    }
}
