import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

// Scene-transition editor (docs/UI-REFRESH.md Phase 2, Task A).
//
// The engine's SceneCollection carries one transition (Fade / 300 ms by default)
// and each Scene may override it (`Scene.transition`: Option<Transition>). The
// engine implements every kind in `ferrous-render/src/transitions.rs`, so this
// editor offers all of them, with the parameters each kind actually needs:
//
//   cut, fade, fade_to_color (bgra), swipe/slide (direction), stinger (path,
//   cut point), matte (path, layout, invert), luma (wipe, image, softness,
//   invert).
//
// The document lives in the scene collection, not in `ferrous.config.schema/1`,
// so edits go through `engineBridge.setCollectionJson()` — the same collection
// apply path Scenes/Sources use, and ProfileStore persists it through
// `noteCollectionChanged` (2 s debounce). No crates/ or C++ change is involved.
Item {
    id: root

    // The current transition object ({ kind: {...}, duration_ms: n }) or null.
    property var transition: null
    // Shown/used when `transition` is null (the collection default).
    property var fallback: ({ "kind": { "kind": "fade" }, "duration_ms": 300 })
    // Per-scene mode: a "Use collection default" switch that writes null.
    property bool allowDefault: false
    property bool useDefault: false
    property string statusText: ""

    signal edited(var value)

    readonly property var kinds: [
        { id: "cut", label: "Cut" },
        { id: "fade", label: "Fade" },
        { id: "fade_to_color", label: "Fade to Color" },
        { id: "swipe", label: "Swipe" },
        { id: "slide", label: "Slide" },
        { id: "stinger", label: "Stinger" },
        { id: "matte", label: "Track Matte" },
        { id: "luma", label: "Luma Wipe" }
    ]
    readonly property var directions: [ "Left", "Right", "Up", "Down" ]
    readonly property var matteLayouts: [ "Luma", "Horizontal", "Vertical" ]
    // Built-in wipe maps from ferrous-render's `wipe_value`; unknown names fall
    // back to linear-h there, so only these are offered here.
    readonly property var wipes: [
        "linear-h", "linear-v", "linear-topleft", "linear-topright",
        "barndoor-h", "barndoor-v", "blinds-h", "iris", "square", "clock",
        "fan", "spiral", "cloud", "dissolve", "checkerboard-small", "zigzag-h",
        "sinus9"
    ]

    property bool loading: false
    property string kindId: "fade"
    property var kindObject: ({ "kind": "fade" })
    property int directionIndex: 0
    property int matteLayoutIndex: 0
    property int wipeIndex: 0
    property bool invert: false
    property string hexColor: "#000000"
    property string mediaPath: ""
    property string lumaImage: ""
    property real softness: 0.08
    property real cutPointMs: 500

    implicitHeight: content.implicitHeight

    function indexForKind(id) {
        for (var i = 0; i < kinds.length; ++i) {
            if (kinds[i].id === id)
                return i
        }
        return 1
    }

    function indexIn(list, value) {
        for (var i = 0; i < list.length; ++i) {
            if (list[i] === value)
                return i
        }
        return 0
    }

    function kindLabel(id) {
        for (var i = 0; i < kinds.length; ++i) {
            if (kinds[i].id === id)
                return kinds[i].label
        }
        return id
    }

    function summary(value) {
        var t = value !== undefined && value !== null ? value : root.fallback
        var kind = t.kind !== undefined && t.kind !== null ? t.kind : ({ "kind": "fade" })
        var ms = t.duration_ms !== undefined ? t.duration_ms : 300
        return kindLabel(kind.kind !== undefined ? kind.kind : "fade")
                + (kind.kind === "cut" ? "" : " · " + ms + " ms")
    }

    function hexFromBgra(bgra) {
        if (bgra === undefined || bgra === null || bgra.length < 3)
            return "#000000"
        function part(v) {
            var s = Math.max(0, Math.min(255, Math.round(Number(v)))).toString(16)
            return s.length < 2 ? "0" + s : s
        }
        return "#" + part(bgra[2]) + part(bgra[1]) + part(bgra[0])
    }

    function bgraFromHex(text) {
        var hex = ("" + text).replace("#", "").trim()
        if (hex.length === 8)
            hex = hex.substring(2)              // ignore a leading alpha
        if (hex.length !== 6 || !/^[0-9a-fA-F]{6}$/.test(hex))
            return [ 0, 0, 0, 255 ]
        return [ parseInt(hex.substring(4, 6), 16),
                 parseInt(hex.substring(2, 4), 16),
                 parseInt(hex.substring(0, 2), 16),
                 255 ]
    }

    function load() {
        loading = true
        var t = root.transition !== null && root.transition !== undefined
                ? root.transition : root.fallback
        var kind = t.kind !== undefined && t.kind !== null ? t.kind : ({ "kind": "fade" })
        kindObject = kind
        kindId = kind.kind !== undefined ? kind.kind : "fade"
        kindCombo.currentIndex = indexForKind(kindId)
        durationSpin.value = t.duration_ms !== undefined ? Number(t.duration_ms) : 300
        useDefaultCheck.checked = root.allowDefault && root.useDefault

        directionIndex = kind.direction !== undefined ? indexIn(directions, kind.direction) : 0
        directionCombo.currentIndex = directionIndex
        matteLayoutIndex = kind.layout !== undefined ? indexIn(matteLayouts, kind.layout) : 0
        matteCombo.currentIndex = matteLayoutIndex
        invert = kind.invert === true
        invertCheck.checked = invert
        matteInvertCheck.checked = invert
        hexColor = kind.bgra !== undefined ? hexFromBgra(kind.bgra) : "#000000"
        mediaPath = kind.path !== undefined ? ("" + kind.path) : ""
        mediaField.text = mediaPath
        lumaImage = kind.image !== undefined && kind.image !== null ? ("" + kind.image) : ""
        lumaImageField.text = lumaImage
        softness = kind.softness !== undefined ? Number(kind.softness) : 0.08
        softnessSpin.value = softness
        cutPointMs = kind.cut_point_ms !== undefined ? Number(kind.cut_point_ms) : 500
        cutSpin.value = cutPointMs
        wipeIndex = kind.wipe !== undefined ? indexIn(wipes, kind.wipe) : 0
        wipeCombo.currentIndex = wipeIndex
        loading = false
    }

    function buildKind() {
        var id = kindCombo.currentIndex >= 0 && kindCombo.currentIndex < kinds.length
                ? kinds[kindCombo.currentIndex].id : "fade"
        if (id === "cut")
            return ({ "kind": "cut" })
        if (id === "fade")
            return ({ "kind": "fade" })
        if (id === "fade_to_color")
            return ({ "kind": "fade_to_color", "bgra": bgraFromHex(hexColor) })
        if (id === "swipe")
            return ({ "kind": "swipe", "direction": directions[directionIndex] })
        if (id === "slide")
            return ({ "kind": "slide", "direction": directions[directionIndex] })
        if (id === "stinger")
            return ({ "kind": "stinger", "path": mediaPath,
                      "cut_point_ms": Math.round(cutPointMs) })
        if (id === "matte")
            return ({ "kind": "matte", "path": mediaPath,
                      "layout": matteLayouts[matteLayoutIndex], "invert": invert })
        var luma = { "kind": "luma", "wipe": wipes[wipeIndex],
                     "softness": Math.round(softness * 100) / 100, "invert": invert }
        if (lumaImage !== "")
            luma.image = lumaImage
        return luma
    }

    function currentKind() {
        return kinds[kindCombo.currentIndex >= 0 && kindCombo.currentIndex < kinds.length
                     ? kindCombo.currentIndex : 1].id
    }

    function commit() {
        if (loading)
            return
        root.kindId = currentKind()
        root.kindObject = buildKind()
        var value = null
        if (!(root.allowDefault && useDefaultCheck.checked))
            value = { "kind": root.kindObject,
                      "duration_ms": root.kindId === "cut" ? 0
                                                          : Math.round(durationSpin.value) }
        root.edited(value)
    }

    // ------------------------------------------------------------- document
    function collectionDocument() {
        try {
            return JSON.parse(engineBridge.collectionJson)
        } catch (error) {
            return null
        }
    }

    function applyCollection(value) {
        var doc = collectionDocument()
        if (doc === null) {
            root.statusText = "The scene collection is not available."
            return false
        }
        doc.transition = value
        var ok = engineBridge.setCollectionJson(JSON.stringify(doc))
        root.statusText = ok ? "Saved to the scene collection."
                             : "Could not save: " + engineBridge.collectionStatus
        return ok
    }

    function applyScene(index, useDefault, value) {
        var doc = collectionDocument()
        if (doc === null || doc.scenes === undefined || !doc.scenes[index]) {
            root.statusText = "That scene is no longer in the collection."
            return false
        }
        if (useDefault)
            delete doc.scenes[index].transition
        else
            doc.scenes[index].transition = value
        var ok = engineBridge.setCollectionJson(JSON.stringify(doc))
        root.statusText = ok ? (useDefault ? "Scene follows the collection default."
                                           : "Scene transition saved.")
                             : "Could not save: " + engineBridge.collectionStatus
        return ok
    }

    onTransitionChanged: load()
    Component.onCompleted: load()

    Column {
        id: content
        width: parent.width
        spacing: Theme.space3

        // ------------------------------------------------ use-default switch
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.allowDefault

            FerrousCheck {
                id: useDefaultCheck
                text: qsTr("Use collection default")
                onToggled: {
                    if (root.loading)
                        return
                    root.useDefault = checked
                    root.commit()
                }
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("Collection: %1").arg(root.summary(root.fallback))
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }
        }

        // ------------------------------------------------------ type + time
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Type")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            FerrousCombo {
                id: kindCombo
                Layout.fillWidth: true
                model: {
                    var names = []
                    for (var i = 0; i < root.kinds.length; ++i)
                        names.push(root.kinds[i].label)
                    return names
                }
                onActivated: root.commit()
            }
        }

        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: !(root.allowDefault && useDefaultCheck.checked) && root.currentKind() !== "cut"

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Duration")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            SettingsDragSpin {
                id: durationSpin
                Layout.preferredWidth: 160
                from: 0
                to: 5000
                step: 50
                unit: "ms"
                onCommitted: root.commit()
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("0 ms cuts instantly; the engine eases the rest.")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }
        }

        // --------------------------------------------- fade to colour
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.currentKind() === "fade_to_color"
                     && !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Colour")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            Rectangle {
                width: 42
                height: Theme.controlMd
                radius: Theme.radiusControl
                color: hexColor
                border.width: Theme.borderWidth
                border.color: Theme.border

                MouseArea {
                    anchors.fill: parent
                    onClicked: colourDialog.open()
                }
            }

            FerrousButton {
                text: qsTr("Pick…")
                compact: true
                onClicked: colourDialog.open()
            }

            FerrousField {
                Layout.preferredWidth: 120
                text: root.hexColor
                font.family: Theme.monoFont
                onEditingFinished: {
                    root.hexColor = text
                    root.commit()
                }
            }
        }

        // -------------------------------------------------- direction
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: (root.currentKind() === "swipe" || root.currentKind() === "slide")
                     && !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Direction")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            FerrousCombo {
                id: directionCombo
                Layout.preferredWidth: 180
                model: root.directions
                onActivated: {
                    root.directionIndex = currentIndex
                    root.commit()
                }
            }
        }

        // --------------------------------------------------- media path
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: (root.currentKind() === "stinger" || root.currentKind() === "matte")
                     && !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Video")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            FerrousField {
                id: mediaField
                Layout.fillWidth: true
                text: root.mediaPath
                placeholderText: qsTr("Path to a WebM with alpha (or any video)")
                onEditingFinished: {
                    root.mediaPath = text
                    root.commit()
                }
            }

            FerrousButton {
                text: qsTr("Browse…")
                compact: true
                onClicked: mediaDialog.open()
            }
        }

        // --------------------------------------------- stinger cut point
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.currentKind() === "stinger"
                     && !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Cut at")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            SettingsDragSpin {
                id: cutSpin
                Layout.preferredWidth: 160
                from: 0
                to: 5000
                step: 10
                unit: "ms"
                onCommitted: function (v) {
                    root.cutPointMs = v
                    root.commit()
                }
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("The moment the stinger video hides the switch.")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                elide: Text.ElideRight
            }
        }

        // ------------------------------------------------- matte extras
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.currentKind() === "matte"
                     && !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Layout")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            FerrousCombo {
                id: matteCombo
                Layout.preferredWidth: 180
                model: root.matteLayouts
                onActivated: {
                    root.matteLayoutIndex = currentIndex
                    root.commit()
                }
            }

            FerrousCheck {
                id: matteInvertCheck
                text: qsTr("Invert")
                onToggled: {
                    root.invert = checked
                    root.commit()
                }
            }
        }

        // --------------------------------------------------- luma extras
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.currentKind() === "luma"
                     && !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Wipe")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            FerrousCombo {
                id: wipeCombo
                Layout.preferredWidth: 200
                model: root.wipes
                onActivated: {
                    root.wipeIndex = currentIndex
                    root.commit()
                }
            }

            Text {
                Layout.preferredWidth: 64
                text: qsTr("Softness")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            SettingsDragSpin {
                id: softnessSpin
                Layout.preferredWidth: 120
                from: 0
                to: 1
                step: 0.01
                decimals: 2
                onCommitted: function (v) {
                    root.softness = v
                    root.commit()
                }
            }

            FerrousCheck {
                id: invertCheck
                text: qsTr("Invert")
                onToggled: {
                    root.invert = checked
                    root.commit()
                }
            }
        }

        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.currentKind() === "luma"
                     && !(root.allowDefault && useDefaultCheck.checked)

            Text {
                Layout.preferredWidth: 120
                text: qsTr("Map image")
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontBody
            }

            FerrousField {
                id: lumaImageField
                Layout.fillWidth: true
                placeholderText: qsTr("Optional greyscale map (overrides the wipe)")
                onEditingFinished: {
                    root.lumaImage = text
                    root.commit()
                }
            }

            FerrousButton {
                text: qsTr("Browse…")
                compact: true
                onClicked: wipeDialog.open()
            }
        }

        Text {
            width: parent.width
            visible: text !== ""
            text: root.statusText
            color: root.statusText.indexOf("Could not") === 0
                   || root.statusText.indexOf("not available") >= 0
                   ? Theme.warn : Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            wrapMode: Text.WordWrap
        }
    }

    ColorDialog {
        id: colourDialog
        title: qsTr("Fade colour")
        selectedColor: root.hexColor
        onAccepted: {
            root.hexColor = "" + selectedColor
            root.commit()
        }
    }

    FileDialog {
        id: mediaDialog
        title: qsTr("Stinger / matte video")
        fileMode: FileDialog.OpenFile
        nameFilters: [ "Videos (*.webm *.mp4 *.mov *.mkv)", "All files (*)" ]
        onAccepted: {
            root.mediaPath = root.urlToPath(selectedFile)
            root.commit()
        }
    }

    FileDialog {
        id: wipeDialog
        title: qsTr("Luma wipe map")
        fileMode: FileDialog.OpenFile
        nameFilters: [ "Images (*.png *.jpg *.jpeg *.bmp)", "All files (*)" ]
        onAccepted: {
            root.lumaImage = root.urlToPath(selectedFile)
            root.commit()
        }
    }

    function urlToPath(url) {
        var text = "" + url
        if (text.indexOf("file:///") === 0)
            text = text.substring(8)
        else if (text.indexOf("file://") === 0)
            text = text.substring(7)
        try {
            return decodeURIComponent(text)
        } catch (error) {
            return text
        }
    }
}
