import QtQuick

// Icon.qml — one glyph from ui-qt/icons/ at a rung of the size ladder.
//
// NOT REGISTERED. Nothing imports this file yet; adding it to the QML module is
// a later task (see README.md §9). It has no C++ dependency and no Theme import:
// a default `Theme` reference would make this file unloadable until the module
// exists, and this directory must stay inert. Callers pass Theme tokens:
//
//     Icon { name: "record"; size: Theme.iconMd; color: Theme.muted; tinted: true }
//
// Sizes are 12 / 14 / 16 / 20 / 24 (Theme.iconSm / iconMd / iconLg / iconXl; 14
// has no token yet). One size per context — the stroke is not thickened to fake
// weight at 12.
//
// COLOUR. The svgs are stroked with `currentColor`, which Qt 6.8 resolves to
// black: there is no QML colour context for it, and no runtime tint without
// Qt5Compat's ColorOverlay (not installed) or a shader pass (docs/GPU-BUDGET.md
// rejects it). So the tint is a build-time file: generate-tinted.ps1 writes
// variants/<rrggbb>/<name>.svg with the stroke colour substituted. `tinted`
// selects those; the default (false) loads the base file, which is correct for
// previews and tests and wrong for the product. A missing variant warns once and
// falls back — it never invents a colour.
//
// The glyph is decorative: Accessible.ignored keeps it out of the Tab order and
// out of the unnamed-stop audit. The control around it carries the name.

Item {
    id: root

    // File name without the extension, from manifest.json.
    property string name: ""

    // A rung of the ladder: 12, 14, 16, 20, 24.
    property int size: 16

    // The tint. Applied only when `tinted` is true.
    property color color: "#e9edf4"

    // Load variants/<rrggbb>/<name>.svg instead of the base file.
    property bool tinted: false

    // Underlying Image status, for preview tooling.
    readonly property int status: image.status

    // <rrggbb>, the variant directory key. RGB only: alpha belongs to `opacity`
    // on the row or button, not to the asset.
    readonly property string colorKey: root.keyOf(root.color)

    readonly property url baseSource: root.name === "" ? "" : Qt.resolvedUrl(root.name + ".svg")
    readonly property url variantSource: root.name === ""
                                         ? ""
                                         : Qt.resolvedUrl("variants/" + root.colorKey + "/" + root.name + ".svg")

    property bool _variantFailed: false

    implicitWidth: root.size
    implicitHeight: root.size

    Accessible.ignored: true

    function hex2(n) {
        return (n < 16 ? "0" : "") + n.toString(16)
    }

    function keyOf(c) {
        return hex2(Math.round(Math.max(0, Math.min(1, c.r)) * 255))
             + hex2(Math.round(Math.max(0, Math.min(1, c.g)) * 255))
             + hex2(Math.round(Math.max(0, Math.min(1, c.b)) * 255))
    }

    function _resetVariant() {
        root._variantFailed = false
    }

    onNameChanged: root._resetVariant()
    onColorChanged: root._resetVariant()
    onTintedChanged: root._resetVariant()

    Image {
        id: image
        anchors.fill: parent
        source: (root.tinted && !root._variantFailed) ? root.variantSource : root.baseSource
        sourceSize.width: root.size
        sourceSize.height: root.size
        fillMode: Image.PreserveAspectFit
        smooth: true
        asynchronous: false

        onStatusChanged: {
            if (status === Image.Error && root.tinted && !root._variantFailed) {
                root._variantFailed = true
                console.warn("[icons] no tinted variant for '" + root.name + "' at #" + root.colorKey
                             + " — run ui-qt/icons/generate-tinted.ps1 -Color \"#" + root.colorKey
                             + "\"; falling back to the base file (black)")
            }
        }
    }
}
