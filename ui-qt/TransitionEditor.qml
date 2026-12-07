import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

// Scene-transition editor (docs/UI-REFRESH.md Phase 2, Task A; wave 4 layout).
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
//
// Layout follows docs/mockups/ui-recovery.html §3: the eight kinds are cards
// (no ninth), the stinger's fields are path / cut point / duration, and the one
// thing the model cannot do is drawn as a statement, not as a fake control —
// there is no stinger audio track (`{ path, cut_point_ms }` only). Program
// switches (a Scenes click, studio Take) play the saved transition: the engine
// mixes it on the GPU and reports progress through
// `ferrous_transition_state_json`.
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
    // The engine's own `stinger: …` warning, verbatim, when the caller knows the
    // media could not be opened. Kept for a host that has the log line; the
    // editor's own check below covers the ordinary case.
    property string mediaError: ""
    // A set media path that does not exist is a real failure: the engine's
    // media source cannot open it and logs one `stinger: …` line, then plays no
    // video. The shell can stat the path (engineBridge.fileExists), so the
    // editor reports it on open and on every path edit. An empty path is not an
    // error: no media is a legal stinger/matte.
    readonly property string pathError: {
        const id = root.kinds[root.kindIndex >= 0 && root.kindIndex < root.kinds.length
                              ? root.kindIndex : 1].id
        if (id !== "stinger" && id !== "matte")
            return ""
        if (root.mediaPath.trim() === "")
            return ""
        if (engineBridge.fileExists(root.mediaPath))
            return ""
        return qsTr("The engine cannot open %1: no such file. The switch still runs, "
                    + "but no video plays until the path is fixed.").arg(root.mediaPath)
    }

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
    property int kindIndex: 1
    property int directionIndex: 0
    property int matteLayoutIndex: 0
    property int wipeIndex: 0
    property bool invert: false
    property string hexColor: "#000000"
    property string mediaPath: ""
    property string lumaImage: ""
    property real softness: 0.08
    property real cutPointMs: 500

    // True while "Use collection default" is ticked: the kind cards and every
    // parameter row are not shown at all, because the scene writes no
    // `transition` key (ui-recovery.html §3, "collection default" dock).
    readonly property bool usingDefault: root.allowDefault && useDefaultCheck.checked
    readonly property bool showDetails: !root.usingDefault
    readonly property int kindGridWidth: Math.min(root.width, 620)
    readonly property int kindCardWidth: Math.max(96,
                                                Math.floor((root.kindGridWidth
                                                            - Theme.space3 * 3) / 4))
    // The scrub and the axis are scaled to the transition window, which is the
    // only length the model has; the clip's own length needs a media probe.
    readonly property real cutFraction: {
        var window = Math.round(durationSpin.value)
        if (window <= 0)
            return 0
        return Math.max(0, Math.min(1, root.cutPointMs / window))
    }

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

    // One short, factual line per kind. The wording is the renderer's own
    // behaviour, not a description of the picture it paints.
    function kindHint(id) {
        if (id === "cut")
            return qsTr("instant · no duration")
        if (id === "fade")
            return qsTr("lerp 0 → 1")
        if (id === "fade_to_color")
            return qsTr("bgra fill")
        if (id === "swipe")
            return qsTr("incoming moves")
        if (id === "slide")
            return qsTr("both move")
        if (id === "stinger")
            return qsTr("video · cut point")
        if (id === "matte")
            return qsTr("mask from video")
        return qsTr("wipe map")
    }

    // Segoe MDL2 Assets, the fallback for a kind the sheet does not draw (see
    // kindIcon). Each kind keeps one glyph; none of them carries a meaning on
    // its own (the label is always next to it).
    function kindGlyph(id) {
        if (id === "cut")
            return "\uE8C6"                       // Cut
        if (id === "fade")
            return "\uE706"                       // Brightness
        if (id === "fade_to_color")
            return "\uE790"                       // Color
        if (id === "swipe")
            return "\uE72A"                       // Forward
        if (id === "slide")
            return "\uE7C2"                       // Move
        if (id === "stinger")
            return "\uE768"                       // Play
        if (id === "matte")
            return "\uE81E"                       // Layers
        return "\uE7A1"                           // Contrast
    }

    // The sheet names the icon set actually draws for a kind. The kinds with no
    // honest counterpart (brightness, colour, arrows, layers, contrast) keep
    // their MDL2 glyph from kindGlyph: the label carries the meaning and the
    // mark is decorative either way.
    function kindIcon(id) {
        if (id === "cut")
            return "scissors"
        if (id === "fade")
            return "transition"
        if (id === "stinger")
            return "play"
        return ""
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
        kindIndex = indexForKind(kindId)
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
        var id = currentKind()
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
        return kinds[kindIndex >= 0 && kindIndex < kinds.length ? kindIndex : 1].id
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

    // Picking a card is a click on an already-loaded value, so an unchanged
    // pick must not mark the dialog dirty.
    function selectKind(index) {
        if (loading || index < 0 || index >= kinds.length || index === root.kindIndex)
            return
        root.kindIndex = index
        root.commit()
    }

    // The scrub edits the cut point, which is a point: 10 ms per step, not the
    // duration's 50 (ui-recovery.html, Decisions "duration").
    function setCutFromFraction(fraction) {
        var window = Math.round(durationSpin.value)
        if (window <= 0)
            return
        var ms = Math.round(Math.max(0, Math.min(1, fraction)) * window / 10) * 10
        if (ms === Math.round(root.cutPointMs))
            return
        root.cutPointMs = ms
        cutSpin.value = ms
        root.commit()
    }

    function nudgeCut(delta) {
        var ms = Math.max(0, Math.min(5000, Math.round(root.cutPointMs) + delta))
        if (ms === Math.round(root.cutPointMs))
            return
        root.cutPointMs = ms
        cutSpin.value = ms
        root.commit()
    }

    function timeText(ms) {
        var value = Math.round(ms)
        return value >= 1000 ? (value / 1000).toFixed(2) + " s" : value + " ms"
    }

    function axisLabel(slot) {
        var window = Math.round(durationSpin.value)
        if (slot === 0)
            return "0"
        if (slot === 4)
            return root.timeText(window)
        return "" + Math.round(window * slot / 4)
    }

    function cutStatusText() {
        var window = Math.round(durationSpin.value)
        if (window <= 0)
            return qsTr("A 0 ms duration cuts instantly.")
        if (Math.round(root.cutPointMs) > window)
            return qsTr("Past the %1 transition: the outgoing scene holds.").arg(
                        root.timeText(window))
        return qsTr("within the %1 transition").arg(root.timeText(window))
    }

    // The direction is the travel direction (ferrous-render/src/transitions.rs:
    // 30-38), so a Swipe "Left" moves the picture left, i.e. the incoming scene
    // enters from the right, and a Slide "Left" pushes the outgoing one left.
    function entryPhrase(direction) {
        if (direction === "Left")
            return qsTr("from the right")
        if (direction === "Right")
            return qsTr("from the left")
        if (direction === "Up")
            return qsTr("from below")
        return qsTr("from above")
    }

    function exitPhrase(direction) {
        if (direction === "Left")
            return qsTr("to the left")
        if (direction === "Right")
            return qsTr("to the right")
        if (direction === "Up")
            return qsTr("to the top")
        return qsTr("to the bottom")
    }

    // A sentence about the saved value. The switch itself is played by the render loop (the GPU
    // mix for anything but a cut); this editor only writes the collection document.
    function previewText() {
        var id = currentKind()
        var window = Math.round(durationSpin.value)
        var cut = Math.round(root.cutPointMs)
        if (id === "cut")
            return qsTr("On the next Program switch: a hard cut to the incoming scene. "
                        + "Nothing eases and nothing plays.")
        if (id === "fade")
            return qsTr("On the next Program switch: the incoming scene fades in over the "
                        + "outgoing one for %1 ms.").arg(window)
        if (id === "fade_to_color")
            return qsTr("On the next Program switch: the picture fades to %1, then the "
                        + "incoming scene fades in; %2 ms in total.").arg(root.hexColor).arg(window)
        if (id === "swipe")
            return qsTr("On the next Program switch: the incoming scene slides in over the "
                        + "outgoing one %1 for %2 ms.")
                    .arg(entryPhrase(directions[directionIndex])).arg(window)
        if (id === "slide")
            return qsTr("On the next Program switch: the incoming scene pushes the outgoing "
                        + "one %1 for %2 ms.")
                    .arg(exitPhrase(directions[directionIndex])).arg(window)
        if (id === "stinger") {
            if (window <= 0)
                return qsTr("A 0 ms duration is a hard cut: the stinger never plays.")
            if (cut > window)
                return qsTr("The cut at %1 ms is past the %2 ms duration: the outgoing scene "
                            + "holds and the video's tail is dropped.").arg(cut).arg(window)
            return qsTr("On the next Program switch: 0–%1 ms the outgoing scene sits under the "
                        + "stinger video, then a hard cut to the incoming scene, then the video "
                        + "over it until %2 ms. Audio is not part of it.").arg(cut).arg(window)
        }
        if (id === "matte")
            return qsTr("On the next Program switch: the matte video's brightness reveals the "
                        + "incoming scene for %1 ms (white = incoming, black = outgoing).").arg(window)
        return qsTr("On the next Program switch: the %1 wipe reveals the incoming scene, dark "
                    + "pixels first, over %2 ms.").arg(wipes[wipeIndex]).arg(window)
    }

    function hasMediaError() {
        return (root.mediaError !== "" || root.pathError !== "")
                && (root.currentKind() === "stinger" || root.currentKind() === "matte")
    }

    // What the engine actually does with no video: a stinger's picture is a cut
    // underneath the overlay, so the outgoing scene holds until the cut point
    // and the incoming one shows after it; a matte holds the outgoing scene for
    // the whole transition (blend_transition_cpu / GpuCompositor::compose_transition).
    // Neither draws a video and neither aborts the switch.
    function missingMediaBehaviourText() {
        var window = Math.round(durationSpin.value)
        if (root.currentKind() === "matte" || Math.round(root.cutPointMs) >= window)
            return qsTr("The switch still runs: the outgoing scene is held for the whole %1. "
                        + "No video plays, and the log carries one stinger: line.")
                    .arg(root.timeText(window))
        return qsTr("The switch still runs: the outgoing scene is held until %1 ms, then the "
                    + "incoming scene is shown. No video plays, and the log carries one "
                    + "stinger: line.").arg(Math.round(root.cutPointMs))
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

    // ------------------------------------------------------------------ view
    Column {
        id: content
        width: parent.width
        spacing: Theme.space3

        // -------------------------------------------- use collection default
        // Ticked, the scene writes no `transition` key and follows the
        // collection — the collection's live value is printed beside it.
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
                horizontalAlignment: Text.AlignRight
                text: qsTr("Collection: %1").arg(root.summary(root.fallback))
                color: Theme.faint
                font.family: Theme.monoFont
                font.pixelSize: Theme.fontMicro
                elide: Text.ElideRight
            }
        }

        // Ticked, the scene writes no `transition` key at all. The collection's
        // value above is the live one, so a later change there reaches this
        // scene too; the kind cards and every parameter row stay hidden.
        Text {
            width: parent.width
            visible: root.usingDefault
            text: qsTr("This scene writes no transition key, so it follows the collection — "
                       + "including the next change made there.")
            color: Theme.faint
            font.family: Theme.uiFont
            font.pixelSize: Theme.fontMeta
            lineHeight: Theme.leadingMeta
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }

        // ------------------------------------------------------ kind cards
        // Exactly the eight TransitionKind variants; there is no ninth.
        Column {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails

            RowLayout {
                width: parent.width
                spacing: Theme.space3

                SectionLabel {
                    text: Theme.uppercaseHeaders ? qsTr("KIND") : qsTr("Kind")
                }

                Item { Layout.fillWidth: true }

                Text {
                    text: qsTr("every one is a TransitionKind in the renderer")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }
            }

            Grid {
                id: kindGrid
                columns: 4
                spacing: Theme.space3
                width: root.kindCardWidth * 4 + Theme.space3 * 3

                Repeater {
                    model: root.kinds

                    KindCard {
                        required property int index
                        required property var modelData
                        width: root.kindCardWidth
                        height: 56
                        kindIndex: index
                        label: modelData.label
                        hint: root.kindHint(modelData.id)
                        glyph: root.kindGlyph(modelData.id)
                        iconName: root.kindIcon(modelData.id)
                        current: root.kindIndex === index
                        onActivated: root.selectKind(index)
                    }
                }
            }
        }

        // ------------------------------------- video path (stinger / matte)
        Column {
            width: parent.width
            spacing: Theme.space2
            visible: root.showDetails
                     && (root.currentKind() === "stinger" || root.currentKind() === "matte")

            RowLayout {
                width: parent.width
                spacing: Theme.space3

                FieldLabel { text: qsTr("Video") }

                FerrousField {
                    id: mediaField
                    Layout.fillWidth: true
                    text: root.mediaPath
                    invalid: root.hasMediaError()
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

            // The engine's own wording, verbatim, when a host hands it over;
            // otherwise the shell's own check (engineBridge.fileExists) says
            // the path is not there. Both describe the same outcome.
            Rectangle {
                width: parent.width
                height: mediaErrorColumn.implicitHeight + Theme.space3 * 2
                radius: Theme.radiusControl
                color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.08)
                border.width: Theme.borderWidth
                border.color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.34)
                visible: root.hasMediaError()

                Row {
                    anchors.fill: parent
                    anchors.margins: Theme.space3
                    spacing: Theme.space2

                    Icon {
                        name: "warning"
                        size: Theme.iconSm
                        color: Theme.warn
                        tinted: true
                    }

                    Column {
                        id: mediaErrorColumn
                        width: parent.width - Theme.iconSm - Theme.space2
                        spacing: Theme.space1

                        Text {
                            width: parent.width
                            text: root.currentKind() === "matte"
                                  ? qsTr("The matte video is not there. The path is kept, so "
                                         + "nothing else is lost.")
                                  : qsTr("The stinger video is not there. The path is kept, so "
                                         + "nothing else is lost.")
                            color: Theme.text
                            font.family: Theme.uiFont
                            font.pixelSize: Theme.fontMeta
                            lineHeight: Theme.leadingMeta
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WordWrap
                        }

                        Text {
                            width: parent.width
                            text: root.mediaError !== "" ? root.mediaError : root.pathError
                            color: Theme.muted
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMicro
                            lineHeight: 12
                            lineHeightMode: Text.FixedHeight
                            wrapMode: Text.WrapAnywhere
                        }
                    }
                }
            }

            Text {
                width: parent.width
                visible: root.hasMediaError()
                text: root.missingMediaBehaviourText()
                color: Theme.muted
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
                wrapMode: Text.WordWrap
            }

            RowLayout {
                width: parent.width
                spacing: Theme.space3
                visible: root.hasMediaError()

                FieldLabel { text: qsTr("Fix") }

                FerrousButton {
                    text: qsTr("Use Cut instead")
                    compact: true
                    onClicked: root.selectKind(root.indexForKind("cut"))
                }

                Text {
                    Layout.fillWidth: true
                    text: qsTr("The cut point and the duration stay in the editor.")
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }
            }
        }

        // ------------------------------------------------ stinger audio row
        // TransitionKind::Stinger is { path, cut_point_ms }: there is no track
        // and no volume to bind. Drawn disabled so the gap is visible, not
        // hidden — no dB number is invented for it.
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails && root.currentKind() === "stinger"

            FieldLabel { text: qsTr("Audio") }

            Column {
                Layout.fillWidth: true
                spacing: Theme.space2

                Rectangle {
                    width: parent.width
                    height: Theme.controlMd
                    radius: Theme.radiusControl
                    color: Theme.surface
                    border.width: Theme.borderWidth
                    border.color: Theme.border

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: Theme.space3
                        anchors.rightMargin: Theme.space2
                        spacing: Theme.space2

                        Icon {
                            name: "lock"
                            size: Theme.iconSm
                            color: Theme.disabledText
                            tinted: true
                        }

                        Rectangle {
                            Layout.fillWidth: true
                            Layout.preferredHeight: 3
                            radius: 1
                            color: Theme.track
                        }

                        Text {
                            text: qsTr("— dB")
                            color: Theme.disabledText
                            font.family: Theme.monoFont
                            font.pixelSize: Theme.fontMeta
                        }

                        Chip {
                            label: qsTr("no field")
                            tint: Theme.faint
                        }
                    }
                }

                Text {
                    width: parent.width
                    textFormat: Text.StyledText
                    text: qsTr("%1 is %2: no track and no volume. Drawn disabled so the gap is "
                               + "visible, not hidden.")
                          .arg(root.monospace("TransitionKind::Stinger"))
                          .arg(root.monospace("{ path, cut_point_ms }"))
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    lineHeight: Theme.leadingMeta
                    lineHeightMode: Text.FixedHeight
                    wrapMode: Text.WordWrap
                }
            }
        }

        // --------------------------------------------------- cut point scrub
        // The video does not cut; the picture under it does. The marker is a
        // point, so it is silent about a duration.
        Column {
            width: parent.width
            spacing: Theme.space2
            visible: root.showDetails && root.currentKind() === "stinger"

            RowLayout {
                width: parent.width
                spacing: Theme.space3

                FieldLabel { text: qsTr("Cut at") }

                SettingsDragSpin {
                    id: cutSpin
                    Layout.preferredWidth: 110
                    from: 0
                    to: 5000
                    step: 10
                    unit: "ms"
                    accessibleName: qsTr("Cut point")
                    onCommitted: function (v) {
                        root.cutPointMs = v
                        root.commit()
                    }
                }

                Item { Layout.fillWidth: true }

                Text {
                    text: root.cutStatusText()
                    color: Math.round(root.cutPointMs) > Math.round(durationSpin.value)
                           ? Theme.warn : Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }
            }

            Item {
                id: scrub
                width: parent.width
                height: strip.height + Theme.space1 * 2
                activeFocusOnTab: true
                Accessible.role: Accessible.Slider
                Accessible.name: qsTr("Cut point")
                Accessible.description: qsTr("%1 milliseconds").arg(Math.round(root.cutPointMs))

                Keys.onLeftPressed: root.nudgeCut(-10)
                Keys.onRightPressed: root.nudgeCut(10)

                Rectangle {
                    id: strip
                    y: Theme.space1
                    width: parent.width
                    height: 22
                    radius: Theme.radiusXs
                    color: Theme.bg
                    border.width: Theme.borderWidth
                    border.color: Theme.lineSoft
                    clip: true

                    Repeater {
                        model: [ 0.25, 0.5, 0.75 ]

                        Rectangle {
                            x: Math.round(parent.width * modelData)
                            width: Theme.dividerWidth
                            height: parent.height
                            color: Theme.lineSoft
                        }
                    }

                    Rectangle {
                        width: Math.round(strip.width * root.cutFraction)
                        height: strip.height
                        color: Theme.accentSoft
                    }

                    Rectangle {
                        x: Math.round(strip.width * root.cutFraction) - 1
                        width: 2
                        height: strip.height
                        color: Theme.warn
                    }

                    Text {
                        x: Math.min(Math.round(strip.width * root.cutFraction) + Theme.space3,
                                    strip.width - width)
                        y: Theme.space1
                        text: qsTr("switch here")
                        color: Theme.warn
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }

                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.SizeHorCursor
                        onPressed: function (mouse) {
                            scrub.forceActiveFocus()
                            root.setCutFromFraction(mouse.x / strip.width)
                        }
                        onPositionChanged: function (mouse) {
                            if (pressed)
                                root.setCutFromFraction(mouse.x / strip.width)
                        }
                    }
                }

                Rectangle {
                    anchors.fill: strip
                    anchors.margins: -Theme.space1
                    radius: strip.radius + Theme.space1
                    color: "transparent"
                    border.width: Theme.focusWidth
                    border.color: Theme.text
                    visible: scrub.activeFocus
                }
            }

            Row {
                width: parent.width

                Repeater {
                    model: 5

                    Text {
                        required property int index

                        width: Math.floor(parent.width / 5)
                        horizontalAlignment: index === 0 ? Text.AlignLeft
                                         : index === 4 ? Text.AlignRight
                                                       : Text.AlignHCenter
                        text: root.axisLabel(index)
                        color: Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMicro
                    }
                }
            }
        }

        // ------------------------------------------------------- duration
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails && root.currentKind() !== "cut"

            FieldLabel { text: qsTr("Duration") }

            SettingsDragSpin {
                id: durationSpin
                Layout.preferredWidth: 120
                from: 0
                to: 5000
                step: 50
                unit: "ms"
                accessibleName: qsTr("Transition duration")
                onCommitted: root.commit()
            }

            Text {
                Layout.fillWidth: true
                text: qsTr("0 ms cuts instantly; 0–5000, step 50.")
                color: Theme.faint
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontMeta
                lineHeight: Theme.leadingMeta
                lineHeightMode: Text.FixedHeight
                wrapMode: Text.WordWrap
            }
        }

        // ------------------------------------------------- fade to colour
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails && root.currentKind() === "fade_to_color"

            FieldLabel { text: qsTr("Colour") }

            Rectangle {
                Layout.preferredWidth: 42
                Layout.preferredHeight: Theme.controlMd
                radius: Theme.radiusControl
                color: root.hexColor
                border.width: Theme.borderWidth
                border.color: Theme.border

                // A pointer duplicate of the "Pick…" button beside it. The
                // button is the keyboard path; an unlabelled click target here
                // would be a second, unnamed stop for a screen reader.
                Accessible.ignored: true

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
                Accessible.name: qsTr("Fade colour hex value")
                Accessible.description: qsTr("Six-digit hex colour, without the #.")
                onEditingFinished: {
                    root.hexColor = text
                    root.commit()
                }
            }
        }

        // ------------------------------------------------------- direction
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails
                     && (root.currentKind() === "swipe" || root.currentKind() === "slide")

            FieldLabel { text: qsTr("Direction") }

            FerrousCombo {
                id: directionCombo
                Layout.preferredWidth: 160
                model: root.directions
                Accessible.name: qsTr("Direction")
                onActivated: {
                    root.directionIndex = currentIndex
                    root.commit()
                }
            }
        }

        // ---------------------------------------------------- matte extras
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails && root.currentKind() === "matte"

            FieldLabel { text: qsTr("Layout") }

            FerrousCombo {
                id: matteCombo
                Layout.preferredWidth: 160
                model: root.matteLayouts
                Accessible.name: qsTr("Matte layout")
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

        // ----------------------------------------------------- luma extras
        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails && root.currentKind() === "luma"

            FieldLabel { text: qsTr("Wipe") }

            FerrousCombo {
                id: wipeCombo
                Layout.fillWidth: true
                model: root.wipes
                Accessible.name: qsTr("Wipe map")
                onActivated: {
                    root.wipeIndex = currentIndex
                    root.commit()
                }
            }
        }

        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails && root.currentKind() === "luma"

            FieldLabel { text: qsTr("Softness") }

            SettingsDragSpin {
                id: softnessSpin
                Layout.preferredWidth: 110
                from: 0
                to: 1
                step: 0.01
                decimals: 2
                accessibleName: qsTr("Wipe softness")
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

            Item { Layout.fillWidth: true }
        }

        RowLayout {
            width: parent.width
            spacing: Theme.space3
            visible: root.showDetails && root.currentKind() === "luma"

            FieldLabel { text: qsTr("Map image") }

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

        // -------------------------------------------------------- preview
        // A statement of the saved value, not a play button: the next Program switch plays it, and
        // the render loop's frame-clock progress is readable through the transition state JSON.
        Rectangle {
            width: parent.width
            height: previewColumn.implicitHeight + Theme.space3 * 2
            radius: Theme.radiusSm
            color: Theme.surface
            border.width: Theme.borderWidth
            border.color: Theme.lineSoft
            visible: root.showDetails

            Column {
                id: previewColumn
                x: Theme.space3
                y: Theme.space3
                width: parent.width - Theme.space3 * 2
                spacing: Theme.space2

                RowLayout {
                    width: parent.width
                    spacing: Theme.space2

                    SectionLabel { text: qsTr("Preview") }

                    Chip {
                        label: qsTr("next switch")
                        tint: Theme.accent
                        Accessible.name: qsTr("Preview of the next switch")
                    }

                    Chip {
                        label: qsTr("GPU mix")
                        tint: root.currentKind() === "cut" ? Theme.faint : Theme.accent
                        // The chip word alone ("GPU mix") does not say which way it
                        // applies; the name carries the state.
                        Accessible.name: root.currentKind() === "cut"
                                         ? qsTr("A cut runs no mix pass")
                                         : qsTr("The switch is mixed on the GPU")
                    }

                    Item { Layout.fillWidth: true }
                }

                Text {
                    width: parent.width
                    text: root.previewText()
                    color: Theme.text
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    lineHeight: Theme.leadingMeta
                    lineHeightMode: Text.FixedHeight
                    wrapMode: Text.WordWrap
                    Accessible.role: Accessible.StaticText
                    Accessible.name: qsTr("Next switch: %1").arg(root.previewText())
                }

                Text {
                    width: parent.width
                    textFormat: Text.StyledText
                    text: root.currentKind() === "cut"
                          ? qsTr("A Scenes click or studio Take cuts straight to the new scene: "
                                 + "no mix pass runs, so nothing is added to the frame.")
                          : qsTr("A Scenes click or studio Take plays this %1 over the program "
                                 + "picture; the render loop mixes it on the GPU and reports "
                                 + "frame-clock progress through ferrous_transition_state_json.")
                                .arg(root.summary({ "kind": root.kindObject,
                                                     "duration_ms": Math.round(durationSpin.value) }))
                    color: Theme.faint
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMicro
                    lineHeight: 13
                    lineHeightMode: Text.FixedHeight
                    wrapMode: Text.WordWrap
                }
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
            lineHeight: Theme.leadingMeta
            lineHeightMode: Text.FixedHeight
            wrapMode: Text.WordWrap
        }
    }

    // --------------------------------------------------------------- helpers
    // Wraps a fragment in the mono face without a second Text (the notes are
    // one sentence, not a table).
    function monospace(fragment) {
        return "<font family=\"" + Theme.monoFont + "\">" + fragment + "</font>"
    }

    // ------------------------------------------------------------ components
    component FieldLabel: Text {
        Layout.preferredWidth: 120        // label column, as in the form rows it sits in
        color: Theme.muted
        font.family: Theme.uiFont
        font.pixelSize: Theme.fontBody
        elide: Text.ElideRight
        verticalAlignment: Text.AlignVCenter
    }

    component SectionLabel: Text {
        color: Theme.faint
        font.family: Theme.monoFont
        font.pixelSize: Theme.fontMicro
        font.letterSpacing: 1
    }

    // A 16 px pill. States of the app, never a control: it has no hover and no
    // press, because it is not clickable.
    component Chip: Rectangle {
        property string label: ""
        property color tint: Theme.faint

        implicitWidth: chipText.implicitWidth + Theme.space3 * 2
        // 16 px at 100 %; the label is 9 px text, so the pill follows it or a
        // 200 % label overflows the old fixed 16 px height.
        implicitHeight: Theme.scaled(16)
        radius: Theme.pill(implicitHeight)
        color: Qt.rgba(tint.r, tint.g, tint.b, 0.12)
        border.width: Theme.borderWidth
        border.color: Qt.rgba(tint.r, tint.g, tint.b, 0.40)

        Text {
            id: chipText
            anchors.centerIn: parent
            text: parent.label
            color: parent.tint
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            font.letterSpacing: 0.4
        }
    }

    // One kind card. `current` is the saved/pending kind, not a hover state.
    component KindCard: Button {
        id: card

        property int kindIndex: -1
        property string label: ""
        property string hint: ""
        property string glyph: ""
        property string iconName: ""
        property bool current: false

        signal activated()

        padding: 0
        leftPadding: Theme.space3
        rightPadding: Theme.space3
        topPadding: 0
        bottomPadding: 0
        hoverEnabled: true
        focusPolicy: Qt.StrongFocus
        Accessible.role: Accessible.RadioButton
        Accessible.name: card.label
        Accessible.description: card.hint
        Accessible.checked: card.current

        onClicked: card.activated()

        HoverHandler { id: cardHover }

        contentItem: Item {
            Column {
                anchors.verticalCenter: parent.verticalCenter
                width: parent.width
                spacing: Theme.space1

                Row {
                    width: parent.width
                    spacing: Theme.space2

                    Text {
                        visible: card.iconName === ""
                        text: card.glyph
                        color: card.current ? Theme.accent : Theme.muted
                        font.family: Theme.iconFont
                        font.pixelSize: Theme.iconSm
                    }

                    Icon {
                        visible: card.iconName !== ""
                        name: card.iconName
                        size: Theme.iconSm
                        color: card.current ? Theme.accent : Theme.muted
                        tinted: true
                    }

                    Text {
                        width: parent.width - Theme.iconSm - Theme.space2
                        text: card.label
                        color: Theme.text
                        font.family: Theme.uiFont
                        font.pixelSize: Theme.fontTable
                        font.weight: Font.DemiBold
                        elide: Text.ElideRight
                    }
                }

                Text {
                    width: parent.width
                    text: card.hint
                    color: card.current ? Theme.muted : Theme.faint
                    font.family: Theme.monoFont
                    font.pixelSize: Theme.fontMicro
                    elide: Text.ElideRight
                }
            }
        }

        background: Rectangle {
            radius: Theme.radiusControl
            color: card.current ? Theme.accentSoft
                                : cardHover.hovered ? Theme.hover : Theme.surface
            border.width: Theme.borderWidth
            border.color: card.current ? Theme.accent
                                       : cardHover.hovered ? Theme.hoverBorder
                                                           : Theme.border

            // 2 px keyboard ring outside the card, so nothing moves.
            Rectangle {
                anchors.fill: parent
                anchors.margins: -Theme.space1
                radius: parent.radius + Theme.space1
                color: "transparent"
                border.width: Theme.focusWidth
                border.color: Theme.text
                visible: card.visualFocus
            }

            Behavior on color { ColorAnimation { duration: Theme.animMs } }
            Behavior on border.color { ColorAnimation { duration: Theme.animMs } }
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
