import QtQuick
import QtQuick.Controls
// Kept deliberately: windeployqt stages Qt6QuickEffects.dll (and the
// QtQuick/Effects QML module) for this import, and the installer payload and
// the CI deploy-check both require that DLL by name
// (installer/payload.files.iss, .github/workflows/qt.yml). The C3 corner
// overlay in this file no longer instantiates any effect; drop this import
// only together with those packaging entries.
import QtQuick.Effects
import QtQuick.Layouts
import QtQuick.Shapes

// Centre canvas dock: the program monitor.
//
// The production path is a shared D3D11 texture imported into the Qt Quick
// scene graph by TextureItem, so normal QML overlays, popups and rounded
// clipping compose over the video. The native child-HWND preview remains
// available as a diagnostic fallback (root.nativeFallback).
//
// Refreshed against docs/mockups/ui-studio-v4.html (Studio/Program/Vertical
// segment, PGM screen + 9:16 wedge, Safe area / Grid / Snapshot bar) and
// docs/mockups/ui-vertical-studio.html (the 9:16 target and the TikTok zone
// bands). The frame switch and the two guide toggles are panel-local
// presentation state: they change the chrome drawn around the ONE texture,
// never how it is acquired. The shared ring keeps publishing one composition
// at the output aspect; guides are plain scene-graph quads above the texture
// item (no shader, no second texture, no readback, nothing while off).
Rectangle {
    id: root

    property string sceneName: "Main Scene"
    property real measuredFps: 0
    // The footer reports the program rate, not the UI present rate. With the
    // shared-ring binds the shell presents twice per engine frame (documented
    // in docs/wip/ui-tail/QSG-DOUBLE-PRESENT.md), so frameSwapped reads ~127
    // while the engine is producing 60. The toolbar already prefers the
    // engine's own sample; the preview footer now does too.
    readonly property real displayFps: statsBridge.engineFps >= 0
                                       ? statsBridge.engineFps
                                       : (sharedPreview.active && sharedPreview.fps > 0.5
                                          ? sharedPreview.fps : -1)
    property bool nativeFallback: false
    property alias previewItem: previewArea
    // The approved vertical studio: the same program shown as a 9:16 canvas, fed by the engine's
    // "vertical" shared ring (published only while this pane asks for it). First use enables the
    // vertical canvas in Settings if it is off, so switching does not land on a blank pane.
    // Main.qml demands the vertical ring from `previewPanel.verticalCanvas`.
    property bool verticalCanvas: false
    // The Vertical dock owns the ring while it is open/floating; the 9:16
    // wedge must not hold a second lease on the same controller.
    property bool verticalDockOpen: false
    // The mockup's 9:16 PVW wedge is on screen in Studio frame mode: it shows
    // the engine's vertical ring beside the program, so the vertical target
    // must be requested while the wedge is visible (Main.qml's demand binding).
    // Studio mode's 16:9 preview pane takes this slot while it is on, so the
    // wedge is hidden then (documented in docs/wip/ui-parity/STUDIO-MODE.md).
    readonly property bool pvwVisible: view.mode === 0 && !verticalCanvas && !studioPaneVisible

    // Studio mode (docs/wip/ui-parity/STUDIO-MODE.md): the engine owns the preview/program pair
    // and publishes the preview scene on the "preview" shared ring. `studioMode` is the engine's
    // own `enabled` (Main.qml binds it), so the pane can never claim a mode the engine refused.
    property bool studioMode: false
    // A refused enable (CPU fallback / no preview target) is reported as a toast by Main; the pane
    // itself only exists while the engine's mode is on.
    signal studioUnavailable(string reason)
    readonly property bool studioPaneVisible: studioMode && view.mode === 0 && !verticalCanvas
    // The 9:16 wedge does not own a vertical-ring lease. The live vertical
    // target belongs to the Vertical dock (or the Preview's vertical canvas);
    // a second consumer on the same controller stalled the shared preview after
    // a GPU-epoch rebuild. The wedge is the mockup's placeholder/tag.
    readonly property bool pvwRingWanted: false

    readonly property bool textureLive: !nativeFallback && sharedPreview.active
    // True only for in-scene Item popups; native Popup.Window menus/dialogs can
    // composite over the native WebView2 child and do not need the guard.
    readonly property bool overlayItemOpen: overlayProof.opened
                                             || (overlayCombo.popup !== null
                                                 && overlayCombo.popup.opened)

    function openOverlayPopup() { overlayProof.open() }
    function closeOverlayPopup() { overlayProof.close() }
    function openOverlayCombo() { overlayCombo.popup.open() }
    function closeOverlayCombo() { overlayCombo.popup.close() }

    function setCanvasMode(vertical) {
        if (root.verticalCanvas === vertical)
            return
        root.verticalCanvas = vertical
        if (!vertical)
            return
        // Switching to the vertical canvas is a request for it to exist: apply a 1080x1920 canvas
        // to the engine when Settings has none. An existing size is never overwritten.
        try {
            const s = JSON.parse(engineBridge.settingsJson())
            if (!s.video)
                s.video = {}
            const v = s.video.vertical
            if (!v || v.length !== 2 || v[0] <= 0 || v[1] <= 0) {
                s.video.vertical = [1080, 1920]
                engineBridge.applySettingsAsync(JSON.stringify(s))
                console.log("[preview] enabled the 1080x1920 vertical canvas for the V pane")
            }
        } catch (e) {
            console.warn("[preview] could not enable the vertical canvas:", e)
        }
    }

    // --verify a11y case: the placeholder's font size must be an integer
    // (Qt 6.8.3 drops fractional sizes silently).
    function placeholderPixelSize() { return previewEmpty.titleItem.font.pixelSize }
    function placeholderVisible() { return previewEmpty.visible }

    // ------------------------------------------------- program canvas editing
    // docs/wip/ui-parity/CANVAS-EDITING.md: direct manipulation of the program
    // picture through CanvasEditor. The model is the active scene's source list
    // (injected by Main.qml; this pane never imports the Sources panel) with
    // group ancestry composed into canvas coordinates and the native size from
    // the bridge's own source states. Selection is Main.qml's selectedSourceId,
    // shared with the Sources tree both ways.
    property real selectedSourceId: -1
    property var sceneSources: []
    // A modal dialog or an in-scene popup owns the pointer: the overlay stands
    // down instead of eating its clicks.
    property bool modalOpen: false
    signal sourceSelected(real sourceId)
    // Engine canvas pixels, read when the collection or the engine state
    // changes instead of bound to an engine call.
    property int canvasWidthPx: 1920
    property int canvasHeightPx: 1080

    readonly property bool canvasEditingActive: root.visible && root.textureLive
                                                && !root.nativeFallback
                                                && !root.verticalCanvas
                                                && view.mode !== 2
                                                && !root.studioPaneVisible
                                                && !root.modalOpen
                                                && !root.overlayItemOpen

    function refreshCanvasSize() {
        const size = engineBridge.canvasSize()
        if (size && Number(size.width) > 0 && Number(size.height) > 0) {
            root.canvasWidthPx = Number(size.width)
            root.canvasHeightPx = Number(size.height)
        }
    }

    // Native size per source id (ferrous_source_info), as the bridge reports it.
    function sourceSizeTable() {
        const table = {}
        const states = engineBridge.sourceStates
        for (let i = 0; i < states.length; ++i) {
            table[Number(states[i].id)] = {
                width: Number(states[i].width || 0),
                height: Number(states[i].height || 0)
            }
        }
        return table
    }

    // A group and its members draw as one block at the group's place in the
    // engine list (ferrous-core groups), so the overlay hit-tests the same
    // stacking the compositor does.
    function sourceDrawOrder(list) {
        const byId = {}
        for (let i = 0; i < list.length; ++i)
            byId[Number(list[i].id)] = list[i]
        const emitted = {}
        const order = []
        function emit(item, depth) {
            const id = Number(item.id)
            if (depth > 32 || emitted[id])
                return
            emitted[id] = true
            order.push(item)
            for (let i = 0; i < list.length; ++i) {
                if (Number(list[i].parent || 0) === id)
                    emit(list[i], depth + 1)
            }
        }
        for (let i = 0; i < list.length; ++i) {
            const parent = Number(list[i].parent || 0)
            if (parent !== 0 && byId[parent] !== undefined)
                continue
            emit(list[i], 0)
        }
        for (let i = 0; i < list.length; ++i) {
            if (!emitted[Number(list[i].id)])
                emit(list[i], 0)
        }
        return order
    }

    function programCanvasItems() {
        const list = root.sceneSources
        if (!list || list.length === 0)
            return []
        const byId = {}
        for (let i = 0; i < list.length; ++i)
            byId[Number(list[i].id)] = list[i]
        const sizes = root.sourceSizeTable()
        const order = root.sourceDrawOrder(list)
        const items = []
        for (let i = 0; i < order.length; ++i) {
            const row = order[i]
            // A member's placement is relative to its group: compose the chain.
            let x = Number(row.x || 0)
            let y = Number(row.y || 0)
            let scaleX = Number(row.scaleX !== undefined ? row.scaleX : 1)
            let scaleY = Number(row.scaleY !== undefined ? row.scaleY : 1)
            let parentId = Number(row.parent || 0)
            let hops = 0
            while (parentId !== 0 && byId[parentId] !== undefined && hops < 32) {
                const parent = byId[parentId]
                const parentScale = Number(parent.scaleX !== undefined ? parent.scaleX : 1)
                x = Number(parent.x || 0) + parentScale * x
                y = Number(parent.y || 0) + parentScale * y
                scaleX *= parentScale
                scaleY *= parentScale
                parentId = Number(parent.parent || 0)
                ++hops
            }
            const size = sizes[Number(row.id)]
            const hasSize = size !== undefined && size.width > 0 && size.height > 0
            items.push({
                id: Number(row.id),
                name: String(row.name !== undefined ? row.name : ""),
                x: x,
                y: y,
                scaleX: scaleX,
                scaleY: scaleY,
                rotation: Number(row.rotation || 0),
                cropLeft: Number(row.cropLeft || 0),
                cropTop: Number(row.cropTop || 0),
                cropRight: Number(row.cropRight || 0),
                cropBottom: Number(row.cropBottom || 0),
                sourceWidth: hasSize ? size.width : 0,
                sourceHeight: hasSize ? size.height : 0,
                hasSize: hasSize,
                visible: row.effectiveVisible !== undefined
                         ? row.effectiveVisible === true
                         : row.visible !== false,
                locked: row.locked === true,
                isGroup: row.isGroup === true
            })
        }
        return items
    }

    // The map a source's ancestors apply, so a canvas-space commit can be
    // written back as the member-relative placement the engine stores.
    function programParentMap(id) {
        const list = root.sceneSources
        const byId = {}
        for (let i = 0; i < list.length; ++i)
            byId[Number(list[i].id)] = list[i]
        let item = byId[Number(id)]
        let map = { x: 0, y: 0, scale: 1 }
        let guard = 0
        while (item !== undefined && guard < 32) {
            const parent = byId[Number(item.parent || 0)]
            if (parent === undefined)
                break
            const scale = Number(parent.scaleX !== undefined ? parent.scaleX : 1)
            map = {
                x: Number(parent.x || 0) + scale * map.x,
                y: Number(parent.y || 0) + scale * map.y,
                scale: scale * map.scale
            }
            item = parent
            ++guard
        }
        return map
    }

    function finite(value, fallback) {
        return typeof value === "number" && isFinite(value) ? value : fallback
    }

    // The ONE program write path: the engine treats `transform` as a patch, so
    // only the fields this gesture changed are sent.
    function patchProgramTransform(id, fields) {
        engineBridge.updateSourceJson(Number(id), JSON.stringify({ transform: fields }))
    }

    function commitProgramMove(id, x, y) {
        const map = root.programParentMap(id)
        root.patchProgramTransform(id, {
            x: root.finite((x - map.x) / map.scale, 0),
            y: root.finite((y - map.y) / map.scale, 0)
        })
    }

    function commitProgramResize(id, x, y, scaleX, scaleY) {
        const map = root.programParentMap(id)
        const item = root.programCanvasItems().filter(function (row) {
            return Number(row.id) === Number(id)
        })[0]
        const limit = function (value) {
            const wanted = root.finite(value, 1) / map.scale
            return Math.max(0.01, Math.min(16, wanted))
        }
        const uniform = item !== undefined && item.isGroup === true
        root.patchProgramTransform(id, {
            x: root.finite((x - map.x) / map.scale, 0),
            y: root.finite((y - map.y) / map.scale, 0),
            scale_x: uniform ? limit((scaleX + scaleY) / 2) : limit(scaleX),
            scale_y: uniform ? limit((scaleX + scaleY) / 2) : limit(scaleY)
        })
    }

    function commitProgramRotate(id, degrees) {
        root.patchProgramTransform(id, { rotation: root.finite(degrees, 0) })
    }

    // Crop is in source pixels. A left/top crop also moves the box so the kept
    // picture stays where it was (the engine anchors the box at x/y).
    function commitProgramCrop(id, left, top, right, bottom) {
        const items = root.programCanvasItems()
        let item = null
        for (let i = 0; i < items.length; ++i) {
            if (Number(items[i].id) === Number(id))
                item = items[i]
        }
        if (item === null)
            return
        const map = root.programParentMap(id)
        const l = Math.round(root.finite(left, 0))
        const t = Math.round(root.finite(top, 0))
        const r = Math.round(root.finite(right, 0))
        const b = Math.round(root.finite(bottom, 0))
        const patch = { crop: [l, t, r, b] }
        const deltaLeft = l - item.cropLeft
        const deltaTop = t - item.cropTop
        if (deltaLeft !== 0 || deltaTop !== 0) {
            patch.x = root.finite((item.x + deltaLeft * item.scaleX - map.x) / map.scale, 0)
            patch.y = root.finite((item.y + deltaTop * item.scaleY - map.y) / map.scale, 0)
        }
        root.patchProgramTransform(id, patch)
    }

    // ------------------------------------------------ vertical canvas editing
    // The Preview's Vertical mode shows the engine's vertical ring; until now
    // that picture was read-only, so a drag did nothing and the owner read the
    // vertical canvas as uneditable. The editable surface lives in the Vertical
    // dock, so this pane hosts the SAME overlay (CanvasEditor.qml) over the
    // 9:16 picture, fed by the SAME bridge and committing through the SAME
    // staged setters as the dock (docs/wip/ui-parity/CANVAS-EDITING.md). The
    // Vertical dock keeps its own overlay; both are one write path.
    //
    // Ring-lease rule: this overlay is a picture and pointer surface over the
    // ring this pane ALREADY holds through `verticalCanvas` (Main.qml's demand
    // binding is the one writer of `verticalPreview.paneVisible`). It writes
    // placements and must never acquire a ring of its own: no second
    // VerticalTextureItem and no second lease. While the Vertical dock is open
    // it keeps the lease it already had; this pane never asks for another.
    property real verticalSelectedId: 0

    // The plan rows do not carry the lock flag, so read the collection the tree
    // uses. Same mapping as VerticalPanel.qml's `lockedSourceIds`/`canvasItems`
    // (canvas pixels, float precision kept, crop and native size included).
    // Deliberately duplicated: a shared QML type would have to be registered in
    // ui-qt/CMakeLists.txt (not this lane's file) and would add a second owner
    // for a binder both panels already get from `verticalBridge`.
    readonly property var verticalLockedSourceIds: {
        const table = {}
        const list = engineBridge.sources
        for (let i = 0; i < list.length; ++i) {
            if (list[i].locked === true)
                table[String(list[i].id)] = true
        }
        return table
    }

    readonly property var verticalPlacementItems: {
        const rows = verticalBridge.placements
        const locked = root.verticalLockedSourceIds
        const items = []
        for (let i = 0; i < rows.length; ++i) {
            const row = rows[i]
            items.push({
                id: Number(row.itemId),
                name: String(row.name !== undefined ? row.name : ""),
                x: Number(row.x),
                y: Number(row.y),
                scaleX: Number(row.scaleX),
                scaleY: Number(row.scaleY),
                rotation: Number(row.rotation || 0),
                cropLeft: Number(row.cropLeft || 0),
                cropTop: Number(row.cropTop || 0),
                cropRight: Number(row.cropRight || 0),
                cropBottom: Number(row.cropBottom || 0),
                sourceWidth: Number(row.sourceWidth || 0),
                sourceHeight: Number(row.sourceHeight || 0),
                hasSize: row.hasSize === true,
                visible: row.visible === true,
                locked: locked[String(row.itemId)] === true,
                isGroup: String(row.kind || "") === "group"
            })
        }
        return items
    }

    // The placement the overlay draws its handles around. Same selection
    // contract as the Vertical dock: the last click wins, and after a re-plan
    // (or an Esc) the first faithful box is the fallback, so the surface always
    // has one Tab-reachable selection instead of none.
    readonly property real verticalActiveId: {
        const rows = verticalBridge.placements
        for (let i = 0; i < rows.length; ++i) {
            if (Number(rows[i].itemId) === Number(root.verticalSelectedId)
                    && rows[i].hasSize === true)
                return Number(root.verticalSelectedId)
        }
        for (let i = 0; i < rows.length; ++i) {
            if (rows[i].hasSize === true && rows[i].visible === true)
                return Number(rows[i].itemId)
        }
        return -1
    }

    // Live only while the pane consumes the vertical ring AND the plan has
    // something to draw: an overlay with no model would eat drags and teach the
    // owner nothing, so the empty state below speaks instead.
    readonly property bool verticalEditingActive: root.visible
                                                  && root.verticalCanvas
                                                  && !root.nativeFallback
                                                  && verticalBridge.available
                                                  && verticalBridge.placementCount > 0
                                                  && !root.modalOpen
                                                  && !root.overlayItemOpen

    // The crop affordance follows whichever overlay is showing. The Vertical
    // dock keeps a local crop toggle; here the one Crop chip owns it for both
    // canvases, so the chip can never claim a crop the active overlay refuses.
    readonly property bool cropAvailable: root.verticalEditingActive
                                          ? verticalCanvasEditor.cropAvailable
                                          : programCanvasEditor.cropAvailable

    // Why the Vertical mode has nothing to edit, in the Vertical dock's own
    // words (VerticalPanel.qml), plus the ring's reason - which is where "the
    // vertical canvas is off" lives. A blank pane reads as "this cannot be
    // dragged"; these lines tell the owner what to turn on or wait for.
    readonly property string verticalEmptyReason: {
        if (!view.verticalKnown)
            return qsTr("Vertical bridge unavailable:\n") + verticalBridge.detail
        if (verticalBridge.placementCount > 0)
            return ""
        let text = verticalBridge.sceneName === ""
                   ? qsTr("Waiting for the engine and the scene plan.\n") + verticalBridge.status
                   : qsTr("No placement to draw. The scene has no source with a picture.")
        // The ring's own reason is where "the vertical canvas is off" (and the
        // Settings > Video fix) lives; only while it is not delivering frames.
        if (!verticalPreview.live && verticalPreview.reasonText !== "")
            text += "\n" + verticalPreview.reasonText
        return text
    }

    // Crop is in source pixels; a left/top crop also moves the placement so the
    // kept picture stays where it was (the plan anchors the box at x/y). Same
    // two staged calls as VerticalPanel.commitPlacementCrop.
    function commitVerticalCrop(id, left, top, right, bottom) {
        const rows = verticalBridge.placements
        let row = null
        for (let i = 0; i < rows.length; ++i) {
            if (Number(rows[i].itemId) === Number(id))
                row = rows[i]
        }
        if (row === null)
            return
        const l = Math.round(left)
        const t = Math.round(top)
        const r = Math.round(right)
        const b = Math.round(bottom)
        const deltaLeft = l - Number(row.cropLeft || 0)
        const deltaTop = t - Number(row.cropTop || 0)
        if (deltaLeft !== 0 || deltaTop !== 0) {
            verticalBridge.setPlacementPosition(id,
                                                Number(row.x) + deltaLeft * Number(row.scaleX),
                                                Number(row.y) + deltaTop * Number(row.scaleY))
        }
        verticalBridge.setPlacementCrop(id, l, t, r, b)
    }

    // --verify reads through functions so the harness never holds the private
    // ids: the hosted editor's own model, whether it is live, and the empty
    // state's reason when the fixture has no plan row to draw.
    function verticalEditorItemCount() { return verticalCanvasEditor.items.length }
    function verticalEditorActive() {
        return verticalCanvasEditor.visible && verticalCanvasEditor.editable
    }
    function verticalEditorItem(id) {
        const list = verticalCanvasEditor.items
        for (let i = 0; i < list.length; ++i) {
            if (Number(list[i].id) === Number(id))
                return list[i]
        }
        return null
    }
    function verticalEditorReason() { return root.verticalEmptyReason }

    // Dock chrome (C03).
    property bool dockActive: false
    signal dockCommand(string command)
    signal snapshotFinished(bool ok, string path)

    // The mockup's Snapshot chip: one user-initiated grab of the program view.
    // This is a click-time readback, not a per-frame copy (GPU budget).
    function takeSnapshot() {
        previewArea.grabToImage(function (result) {
            const path = engineBridge.snapshotPath()
            const ok = result.saveToFile(path)
            root.snapshotFinished(ok, path)
        })
    }

    // The overlay ComboBox/Popup are verify fixtures, not product controls
    // (C15). --verify keeps them for cases 3-6; the product screenshots turn
    // them off explicitly.
    property bool verifyFixtures: verifyMode

    // ------------------------------------------------------------ view state
    // Panel-local only; deliberately NOT part of the panel's public surface.
    // The shell has no runtime canvas switch (the vertical canvas is the
    // Vertical dock plus verticalBridge), so this switch re-frames the one
    // program picture and cannot change what the engine publishes. Read the
    // numbers for the vertical target from the plan rather than inventing
    // them: when the bridge is down only the 9:16 aspect is claimed.
    QtObject {
        id: view

        // 0 Studio (program + vertical target), 1 Program only, 2 Vertical.
        property int mode: 0

        readonly property bool verticalKnown: typeof verticalBridge !== "undefined"
                                              && verticalBridge.available
        readonly property int verticalWidth: verticalKnown ? verticalBridge.canvasWidth : 0
        readonly property int verticalHeight: verticalKnown ? verticalBridge.canvasHeight : 0
        // Platform chrome bands in canvas pixels. The plan's figures win; the
        // fallback is the published TikTok LIVE frame (0-220 top, 1460-1920
        // bottom) so the guide is never blank.
        readonly property int safeTopPx: verticalKnown && verticalBridge.safeTop > 0
                                         ? verticalBridge.safeTop : 220
        readonly property int safeBottomPx: verticalKnown && verticalBridge.safeBottom > 0
                                            ? verticalBridge.safeBottom : 460
        readonly property int canvasPx: verticalKnown && verticalBridge.canvasHeight > 0
                                        ? verticalBridge.canvasHeight : 1920
    }

    // ------------------------------------------------------------------ frame
    // Flat dock cell: the mockup's 1 px grid hairline is the only edge. The
    // native child's clip keeps its own radius (Theme.radiusSm, below).
    color: Theme.panelFill
    radius: 0
    border.width: 0

    // The native child's rounded clip follows the active palette radius.
    Binding {
        target: previewBridge
        property: "cornerRadius"
        value: Theme.radiusSm
    }

    // The mockup's single 30 px `.dockh` (ui-studio-v4.html:209-212): kicker
    // PREVIEW, the Studio|Program|Vertical frame switch beside it, the
    // Horizontal|Vertical canvas switch and the resolution chip on the right
    // (the canvas switch is the build's one addition — it chooses which ring
    // this pane consumes — and it is sanctioned, docs/wip/ui-parity/HANDOFF).
    // Registered with the KDDW title bar through DockActions; the old body
    // header row and its divider are gone with this fold.
    Component {
        id: frameActions

        FerrousSegmented {
            id: frameSwitch
            // 24 px segments + the 2 px well = 26 px inside the 30 px header.
            segmentHeight: Theme.controlSm
            currentIndex: view.mode
            model: [
                {
                    label: qsTr("Studio"),
                    accessibleName: qsTr("Studio frame: program and the vertical target")
                },
                {
                    label: qsTr("Program"),
                    accessibleName: qsTr("Program frame only")
                },
                {
                    label: qsTr("Vertical"),
                    accessibleName: qsTr("Vertical guide over the program")
                }
            ]
            onActivated: function (index) { view.mode = index }

            HoverHandler { id: frameHover }
            FerrousToolTip {
                text: qsTr("Frame only: the program picture is the same in all three")
                shown: frameHover.hovered && !verifyMode
            }
        }
    }

    Component {
        id: previewActions

        Row {
            spacing: Theme.space1

            // The mockup puts the frame switch in the trailing action group
            // before the 1080p chip, not hugging the kicker.
            Loader {
                anchors.verticalCenter: parent.verticalCenter
                sourceComponent: frameActions
            }

            FerrousSegmented {
                id: canvasSwitch
                segmentHeight: Theme.controlSm
                model: [
                    {
                        label: qsTr("Horizontal"), width: Theme.scaled(78),
                        accessibleName: qsTr("Horizontal canvas")
                    },
                    {
                        label: qsTr("Vertical"), width: Theme.scaled(68),
                        accessibleName: qsTr("Vertical canvas")
                    }
                ]
                currentIndex: root.verticalCanvas ? 1 : 0
                onActivated: function (index) { root.setCanvasMode(index === 1) }

                HoverHandler { id: canvasHover }
                FerrousToolTip {
                    text: qsTr("Which canvas the engine publishes here: 16:9 program or the 9:16 vertical canvas")
                    shown: canvasHover.hovered && !verifyMode
                }
            }

            // The mockup's header fact (".chip", ui-studio-v4.html:211): 10 px mono,
            // 1 px --line pill. Vertical mode names the aspect in the same chip.
            FerrousChip {
                anchors.verticalCenter: parent.verticalCenter
                text: root.verticalCanvas ? "1080p \u00b7 9:16" : "1080p"
            }
        }
    }

    Component.onCompleted: {
        DockActions.register("Preview", previewActions)
        root.refreshCanvasSize()
    }
    Component.onDestruction: {
        DockActions.unregister("Preview")
    }

    // Source sizes come from the bridge's own ferrous_source_info cache; asking
    // for them only while the overlay is live keeps the preview at the same
    // cost as before when the pane is showing but nothing is being edited.
    // `statusChanged` fires on every 1 Hz poll, so it is only used to notice the
    // first ready and the end of a settings apply (the things that establish or
    // change the canvas size).
    property bool engineSeenReady: false
    property bool engineWasBusy: false

    Connections {
        target: engineBridge

        function onCollectionChanged() {
            if (root.canvasEditingActive)
                engineBridge.refreshSourceStates()
        }

        function onStatusChanged() {
            const ready = engineBridge.ready
            const busy = engineBridge.busy
            if (ready && (!root.engineSeenReady || (root.engineWasBusy && !busy)))
                root.refreshCanvasSize()
            root.engineSeenReady = ready
            root.engineWasBusy = busy
        }
    }

    onCanvasEditingActiveChanged: {
        if (root.canvasEditingActive) {
            root.refreshCanvasSize()
            engineBridge.refreshSourceStates()
        }
    }

    onSelectedSourceIdChanged: {
        // A new selection may carry a size the cache has not seen yet; only ask
        // when that size is actually missing.
        if (!root.canvasEditingActive || root.selectedSourceId <= 0)
            return
        const items = root.programCanvasItems()
        for (let i = 0; i < items.length; ++i) {
            if (Number(items[i].id) === Number(root.selectedSourceId) && items[i].hasSize)
                return
        }
        engineBridge.refreshSourceStates()
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        ColumnLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            // `.prevwrap{padding:9px;gap:8px}` (ui-studio-v4.html:83). 9 px is
            // off the spacing scale; the mockup's own number wins here.
            Layout.leftMargin: 9
            Layout.rightMargin: 9
            Layout.topMargin: 9
            Layout.bottomMargin: 9
            spacing: Theme.space3

            // ----------------------------------------------------------- stage
            Item {
                id: stage
                Layout.fillWidth: true
                Layout.fillHeight: true

                RowLayout {
                    anchors.fill: parent
                    // `.duo{grid-template-columns:minmax(0,1fr) 72px;gap:8px;
                    // align-items:end}` (ui-studio-v4.html:84): the gap is 8 px.
                    spacing: 8

                    Item {
                        id: screenSlot
                        Layout.fillWidth: true
                        Layout.fillHeight: true

                        Rectangle {
                            id: previewArea
                            objectName: "previewArea"
                            anchors.centerIn: parent
                            // 16:9 program by default; the 9:16 vertical canvas once the H|V
                            // switch asks the engine for that ring. Same slot, same texture
                            // protocol — only the aspect and the producer change.
                            width: Math.max(0, Math.min(parent.width,
                                                        root.verticalCanvas ? parent.height * 9 / 16
                                                                            : parent.height * 16 / 9))
                            height: root.verticalCanvas ? width * 16 / 9 : width * 9 / 16
                            color: Theme.bg
                            radius: Theme.radiusControl
                            border.width: 1
                            // `.scr{box-shadow:inset 0 0 0 1px #000}`
                            border.color: "#000000"
                            clip: true

                            // The program canvas is the one element a screen reader must be
                            // able to find and identify: it has no text of its own.
                            Accessible.role: Accessible.Graphic
                            Accessible.name: qsTr("Program preview")
                            Accessible.description: (root.textureLive
                                                      ? qsTr("Live, %1 fps.").arg(root.displayFps.toFixed(0))
                                                      : qsTr("No signal."))
                                                     + qsTr(" Scene %1.").arg(root.sceneName)
                                                     + (root.nativeFallback ? qsTr(" Native child fallback.") : "")

                            // Shared-texture item. It draws straight into the window's own
                            // scene graph: no layer, no mask pass. The rounded corners are
                            // painted by cornerOverlay below (C3, AUDIT-PREVIEW.md).
                            Item {
                                id: textureLayer
                                anchors.fill: parent
                                visible: !root.nativeFallback && !root.verticalCanvas

                                TextureItem {
                                    id: texturePreview
                                    anchors.fill: parent
                                    // The item tries the engine ring first and falls back to
                                    // the local gradient per frame, so the first paint is
                                    // never black while the engine starts or resizes.
                                    producer: sharedPreview.localProducer
                                    engineProducer: sharedPreview.engineProducer
                                }
                            }

                            // Rounded corners without an offscreen layer (C3): the texture is
                            // rectangular, so the four corner slivers are painted over it in
                            // the pane's own background colour. Each sliver is the exact
                            // inverse of the rounded rect at previewArea.radius
                            // (Theme.radiusControl, DPI scaled) — the straight corner closed
                            // by the same quarter arc the old MultiEffect mask used — so the
                            // geometry is not approximated. The fill is previewArea.color
                            // (Theme.bg, opaque: this pane paints it behind the picture, and
                            // the mask only ever revealed that fill), which also keeps the
                            // overlay correct if the token changes.
                            // Z-order: above the texture, below every guide, badge, chip and
                            // overlay (declaration order, no z). previewArea's 1 px border is
                            // painted under its children and the sliver lies outside the
                            // border's rounded arc, so the border is untouched.
                            Shape {
                                id: cornerOverlay
                                anchors.fill: parent
                                // Same gate as the texture it follows: the vertical canvas
                                // and the native child fallback keep their own (square)
                                // corners, untouched.
                                visible: textureLayer.visible
                                // The mask edge was filtered by the effect's sampling; the
                                // shape has to feather its own arc to match.
                                antialiasing: true

                                readonly property real cornerRadius: Math.max(0,
                                                                             Math.min(previewArea.radius,
                                                                                      width / 2,
                                                                                      height / 2))

                                // The four slivers, each a "straight corner" polygon closed
                                // by the quarter arc of the radius. One ShapePath keeps this
                                // to a handful of cached triangles (rebuilt only when the
                                // path string changes, i.e. on resize). Two subpaths (outer
                                // rect + rounded rect, odd-even) would share their straight
                                // edges with each other and could leave a hairline seam
                                // along the four sides of the picture; the slivers are
                                // therefore written out directly.
                                readonly property string pathData: {
                                    const w = width
                                    const h = height
                                    const r = cornerRadius
                                    if (w <= 0 || h <= 0 || r <= 0)
                                        return ""
                                    return "M 0 0 L " + r + " 0"
                                         + " A " + r + " " + r + " 0 0 0 0 " + r + " Z"
                                         + " M " + w + " 0 L " + w + " " + r
                                         + " A " + r + " " + r + " 0 0 0 " + (w - r) + " 0 Z"
                                         + " M 0 " + h + " L " + r + " " + h
                                         + " A " + r + " " + r + " 0 0 1 0 " + (h - r) + " Z"
                                         + " M " + w + " " + h + " L " + w + " " + (h - r)
                                         + " A " + r + " " + r + " 0 0 1 " + (w - r) + " " + h + " Z"
                                }

                                ShapePath {
                                    fillColor: previewArea.color
                                    strokeWidth: 0
                                    strokeColor: "transparent"
                                    PathSvg { path: cornerOverlay.pathData }
                                }
                            }

                            // The vertical program ring: the engine's "vertical" shared target,
                            // imported with the same zero-copy protocol as the horizontal one. It
                            // draws nothing until the ring delivers, which reveals the notice
                            // beneath instead of a black pane.
                            VerticalTextureItem {
                                anchors.fill: parent
                                visible: root.verticalCanvas && !root.nativeFallback
                                controller: verticalPreview
                            }
                            Text {
                                anchors.centerIn: parent
                                width: Math.min(parent.width - 24, 280)
                                // The ring's own reason while it is not live, and
                                // the Vertical dock's empty-state reasons when the
                                // plan has no placement to draw (so the owner
                                // learns why a drag cannot move anything).
                                visible: root.verticalCanvas && !root.nativeFallback
                                         && (root.verticalEmptyReason !== ""
                                             || !verticalPreview.live)
                                text: root.verticalEmptyReason !== ""
                                      ? root.verticalEmptyReason
                                      : (verticalPreview.reasonText !== ""
                                         ? verticalPreview.reasonText
                                         : qsTr("Starting the vertical canvas\u2026"))
                                color: Theme.faint
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WordWrap
                                horizontalAlignment: Text.AlignHCenter
                                lineHeight: Theme.leadingMeta
                                lineHeightMode: Text.FixedHeight
                            }

                            // ------------------------------------------------- guides
                            // Drawn ABOVE the shared texture and below the badges: a handful of
                            // Rectangles, i.e. extra quads in the same scene graph, never a
                            // second pass over the video and never a copy of it.
                            Item {
                                id: guideLayer
                                anchors.fill: parent
                                visible: !root.nativeFallback

                                // Horizontal canvas: action safe (90 %) and title safe (80 %)
                                // of the program frame, the two rules a horizontal output is
                                // checked against.
                                Rectangle {
                                    visible: view.mode !== 2 && !root.verticalCanvas
                                             && safeAreaChip.checked
                                    x: Math.round(guideLayer.width * 0.05)
                                    y: Math.round(guideLayer.height * 0.05)
                                    width: Math.max(0, guideLayer.width - x * 2)
                                    height: Math.max(0, guideLayer.height - y * 2)
                                    color: "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                          Theme.text.b, 0.28)
                                }

                                Rectangle {
                                    visible: view.mode !== 2 && !root.verticalCanvas
                                             && safeAreaChip.checked
                                    x: Math.round(guideLayer.width * 0.10)
                                    y: Math.round(guideLayer.height * 0.10)
                                    width: Math.max(0, guideLayer.width - x * 2)
                                    height: Math.max(0, guideLayer.height - y * 2)
                                    color: "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                          Theme.text.b, 0.16)
                                }

                                // Rule-of-thirds grid: two verticals, two horizontals.
                                Repeater {
                                    model: 4

                                    Rectangle {
                                        visible: gridChip.checked
                                        width: index < 2 ? Theme.borderWidth : guideLayer.width
                                        height: index < 2 ? guideLayer.height : Theme.borderWidth
                                        x: index < 2 ? Math.round(guideLayer.width * (index + 1) / 3) : 0
                                        y: index < 2 ? 0 : Math.round(guideLayer.height * (index - 1) / 3)
                                        color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                       Theme.text.b, 0.24)
                                    }
                                }

                                // Vertical frame: dim what a 9:16 frame would not keep, then
                                // outline the window. Fractional sizes are fine (they are
                                // geometry, not type); every font below stays an int.
                                Rectangle {
                                    visible: view.mode === 2
                                    x: 0
                                    y: 0
                                    width: Math.max(0, (guideLayer.width - guideLayer.height * 9 / 16) / 2)
                                    height: guideLayer.height
                                    color: Theme.scrim
                                }

                                Rectangle {
                                    visible: view.mode === 2
                                    x: guideLayer.width - width
                                    y: 0
                                    width: Math.max(0, (guideLayer.width - guideLayer.height * 9 / 16) / 2)
                                    height: guideLayer.height
                                    color: Theme.scrim
                                }

                                Rectangle {
                                    id: verticalFrame
                                    visible: view.mode === 2
                                    anchors.centerIn: parent
                                    width: Math.min(guideLayer.width, guideLayer.height * 9 / 16)
                                    height: Math.min(guideLayer.height, guideLayer.width * 16 / 9)
                                    color: "transparent"
                                    border.width: Theme.borderWidth
                                    border.color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                          Theme.text.b, 0.40)

                                    Text {
                                        anchors.left: parent.left
                                        anchors.top: parent.top
                                        anchors.margins: Theme.space2
                                        text: qsTr("9:16")
                                        color: Qt.rgba(Theme.text.r, Theme.text.g,
                                                       Theme.text.b, 0.65)
                                        font.family: Theme.monoFont
                                        font.pixelSize: Theme.fontMicro
                                        font.letterSpacing: 1
                                    }

                                    // TikTok LIVE zones, where the platform covers a 9:16
                                    // frame. Platform chrome from verticalBridge when the plan
                                    // knows it, otherwise the published 220 / 1460-1920 rows.
                                    Rectangle {
                                        id: zoneTop
                                        visible: safeAreaChip.checked
                                        x: 0
                                        y: 0
                                        width: parent.width
                                        height: parent.height * view.safeTopPx / view.canvasPx
                                        color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                       Theme.warn.b, 0.10)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                              Theme.warn.b, 0.34)

                                        Text {
                                            visible: zoneTop.height > Theme.controlSm
                                            anchors.right: parent.right
                                            anchors.bottom: parent.bottom
                                            anchors.margins: Theme.space1
                                            text: "0\u2013" + view.safeTopPx
                                            color: Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Rectangle {
                                        id: zoneBottom
                                        visible: safeAreaChip.checked
                                        x: 0
                                        y: parent.height - height
                                        width: parent.width
                                        height: parent.height * view.safeBottomPx / view.canvasPx
                                        color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                       Theme.warn.b, 0.10)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                              Theme.warn.b, 0.34)

                                        Text {
                                            visible: zoneBottom.height > Theme.controlSm
                                            anchors.left: parent.left
                                            anchors.top: parent.top
                                            anchors.margins: Theme.space1
                                            text: (view.canvasPx - view.safeBottomPx)
                                                  + "\u2013" + view.canvasPx
                                            color: Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Rectangle {
                                        id: zoneRail
                                        visible: safeAreaChip.checked
                                        x: parent.width - width
                                        y: parent.height * 0.31
                                        width: parent.width * 0.11
                                        height: parent.height * 0.41
                                        color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                       Theme.warn.b, 0.10)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.warn.r, Theme.warn.g,
                                                              Theme.warn.b, 0.34)

                                        Text {
                                            visible: zoneRail.height > Theme.controlSm
                                            anchors.horizontalCenter: parent.horizontalCenter
                                            anchors.bottom: parent.bottom
                                            anchors.bottomMargin: Theme.space1
                                            text: qsTr("RAIL")
                                            color: Theme.warn
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }

                                    Rectangle {
                                        id: zoneComments
                                        visible: safeAreaChip.checked
                                        x: 0
                                        y: parent.height * 0.57
                                        width: parent.width * 0.62
                                        height: parent.height * 0.195
                                        color: Qt.rgba(Theme.muted.r, Theme.muted.g,
                                                       Theme.muted.b, 0.03)
                                        border.width: Theme.borderWidth
                                        border.color: Qt.rgba(Theme.muted.r, Theme.muted.g,
                                                              Theme.muted.b, 0.20)

                                        Text {
                                            visible: zoneComments.height > Theme.controlSm
                                            anchors.left: parent.left
                                            anchors.top: parent.top
                                            anchors.margins: Theme.space1
                                            text: qsTr("comments")
                                            color: Theme.muted
                                            font.family: Theme.monoFont
                                            font.pixelSize: Theme.fontMicro
                                        }
                                    }
                                }
                            }

                            // ------------------------------------- direct editing
                            // One shared overlay (CanvasEditor.qml) over the program picture:
                            // drag/resize/rotate/crop with snapping guides. It draws a handful
                            // of 2D items above the texture, never a pass or a read-back, and it
                            // only commits at gesture end. Hidden while the ring is not live, on
                            // the Vertical frame and while a dialog or popup covers the pane.
                            CanvasEditor {
                                id: programCanvasEditor
                                objectName: "programCanvasEditor"
                                anchors.fill: parent
                                visible: root.canvasEditingActive
                                editable: visible
                                canvasWidth: root.canvasWidthPx
                                canvasHeight: root.canvasHeightPx
                                items: root.programCanvasItems()
                                selectedId: root.selectedSourceId
                                integerPixels: true
                                // The program's numeric editor limits (PropertiesPanel).
                                minScale: 0.05
                                maxScale: 3
                                cropMode: cropChip.checked
                                onSelectionRequested: function (id) { root.sourceSelected(id) }
                                onSelectionCleared: root.sourceSelected(-1)
                                onCropModeRequested: function (on) { cropChip.checked = on }
                                onMoveCommitted: function (id, x, y) {
                                    root.commitProgramMove(id, x, y)
                                }
                                onResizeCommitted: function (id, x, y, scaleX, scaleY) {
                                    root.commitProgramResize(id, x, y, scaleX, scaleY)
                                }
                                onRotateCommitted: function (id, degrees) {
                                    root.commitProgramRotate(id, degrees)
                                }
                                onCropCommitted: function (id, left, top, right, bottom) {
                                    root.commitProgramCrop(id, left, top, right, bottom)
                                }
                            }

                            // ------------------------------- vertical direct editing
                            // The Preview's Vertical mode is the SAME editable surface as the
                            // Vertical dock, not a read-only ring. The overlay is anchored
                            // over the 9:16 picture rect (previewArea IS the aspect-correct
                            // 9:16 rect in this mode; CanvasEditor's own fit/letterbox maps
                            // plan canvas pixels into it), feeds the plan's placements and
                            // commits through the bridge's staged setters - one write path,
                            // no engine write until Apply. It adds no texture and no lease.
                            CanvasEditor {
                                id: verticalCanvasEditor
                                objectName: "previewVerticalCanvasEditor"
                                anchors.fill: parent
                                visible: root.verticalEditingActive
                                editable: visible
                                canvasWidth: verticalBridge.canvasWidth
                                canvasHeight: verticalBridge.canvasHeight
                                items: root.verticalPlacementItems
                                selectedId: root.verticalActiveId
                                // The plan keeps float precision; the program rounds.
                                integerPixels: false
                                minScale: 0.01
                                maxScale: 16
                                cropMode: cropChip.checked
                                onSelectionRequested: function (id) { root.verticalSelectedId = id }
                                onSelectionCleared: {
                                    root.verticalSelectedId = 0
                                    cropChip.checked = false
                                }
                                onCropModeRequested: function (on) { cropChip.checked = on }
                                onMoveCommitted: function (id, x, y) {
                                    verticalBridge.setPlacementPosition(id, x, y)
                                }
                                onResizeCommitted: function (id, x, y, scaleX, scaleY) {
                                    verticalBridge.setPlacementScale(id, scaleX, scaleY)
                                    verticalBridge.setPlacementPosition(id, x, y)
                                }
                                onRotateCommitted: function (id, degrees) {
                                    verticalBridge.setPlacementRotation(id, degrees)
                                }
                                onCropCommitted: function (id, left, top, right, bottom) {
                                    root.commitVerticalCrop(id, left, top, right, bottom)
                                }
                            }

                            // Empty stage (C07): 24 px icon, 13/600 title, 12/16 body and
                            // one 28 px action, 280 px max, at 40 % height.
                            FerrousEmptyState {
                                id: previewEmpty
                                anchors.fill: parent
                                visible: root.nativeFallback ? !previewBridge.active
                                                             : !sharedPreview.active
                                glyph: "\uE7B3"
                                busy: engineBridge.busy
                                title: engineBridge.state === "failed"
                                       ? qsTr("The engine could not start")
                                     : engineBridge.state === "starting"
                                       ? qsTr("Starting the engine…")
                                     : engineBridge.state === "applying"
                                       ? qsTr("Applying settings…")
                                       : qsTr("No preview yet")
                                body: engineBridge.state === "failed"
                                      ? qsTr("There is nothing to preview until the engine starts.")
                                    : engineBridge.state === "starting"
                                      ? qsTr("The preview appears when the engine publishes its first frame.")
                                    : engineBridge.state === "applying"
                                      ? qsTr("The preview returns when the new settings land.")
                                      : qsTr("The engine is not publishing frames to the preview.")
                                primaryText: engineBridge.busy ? "" : qsTr("Diagnostics")
                                onPrimaryClicked: root.dockCommand("diagnostics")
                            }

                            // The mockup's corner tag (`.scr .tag`, ui-studio-v4.html:89): bare
                            // 9 px mono at 8/6, #5f6a7a — no scrim pill, no live dot. The old
                            // scrim existed to keep the label legible over bright video; the
                            // mockup puts it on the bare screen. #5f6a7a is below the text
                            // floor on panel, but it is decorative chrome over video (logged
                            // in the parity handoff, not "fixed" by changing the mockup).
                            Text {
                                anchors.left: parent.left
                                anchors.top: parent.top
                                anchors.leftMargin: 8
                                anchors.topMargin: 6
                                visible: !root.nativeFallback
                                text: qsTr("PGM")
                                color: Theme.mockTag
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.letterSpacing: 0.9

                                Accessible.role: Accessible.StaticText
                                Accessible.name: qsTr("Program")
                            }

                            // The scene name, centred (`.scr .nm`, ui-studio-v4.html:88):
                            // 18 px, 650 weight, -0.02 em, #eaf1ff. It names the PROGRAM scene, so
                            // it is hidden in Vertical mode: there it sat on top of the vertical
                            // ring's own label ("the vertical ring is ... delivering frames") and
                            // read as a giant caption over the canvas.
                            Text {
                                anchors.centerIn: parent
                                visible: root.textureLive && !root.nativeFallback && !root.verticalCanvas
                                text: root.sceneName
                                color: Theme.mockInk
                                font.family: Theme.uiFont
                                font.pixelSize: 18
                                font.weight: Font.DemiBold
                                font.letterSpacing: -0.4
                                Accessible.ignored: true
                            }

                            // Abnormal transport state only: the normal run says nothing (the
                            // old "ENGINE SHARED TEXTURE" chip was the loudest element here).
                            Rectangle {
                                anchors.right: parent.right
                                anchors.top: parent.top
                                anchors.margins: Theme.space4
                                visible: root.nativeFallback || sharedPreview.gpuCpuFallback
                                width: fallbackLabel.implicitWidth + Theme.space3 * 2
                                height: 20
                                radius: Theme.radiusBadge
                                color: Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.16)
                                border.width: Theme.borderWidth
                                border.color: Theme.warn

                                Text {
                                    id: fallbackLabel
                                    anchors.centerIn: parent
                                    text: root.nativeFallback ? qsTr("Native child fallback")
                                                              : qsTr("CPU fallback")
                                    color: Theme.warn
                                    font.family: Theme.uiFont
                                    font.pixelSize: Theme.fontMeta
                                    font.weight: Font.DemiBold
                                }
                            }

                            // Demo controls are verify fixtures, not product UI (C15):
                            // they stay in the tree for the --verify popup/combo cases but
                            // never render in a normal run.
                            Row {
                                anchors.top: parent.top
                                anchors.right: parent.right
                                anchors.margins: Theme.space4
                                spacing: Theme.space2
                                visible: root.verifyFixtures && !root.nativeFallback
                                z: 20

                                FerrousCombo {
                                    id: overlayCombo
                                    // Low-opacity fill so the texture stays visible under
                                    // the closed control.
                                    fill: Qt.rgba(0, 0, 0, 0.55)
                                    width: 168
                                    model: [
                                        "Overlay: take 01",
                                        "Overlay: take 02",
                                        "Overlay: take 03"
                                    ]

                                    Component.onCompleted: {
                                        // In-scene dropdown: it must overlap the texture,
                                        // not open as a separate top-level window.
                                        overlayCombo.popup.popupType = Popup.Item
                                        overlayCombo.popup.width = overlayCombo.width
                                    }

                                }

                                FerrousButton {
                                    text: "Popup"
                                    compact: true
                                    implicitHeight: 28
                                    onClicked: overlayProof.open()
                                }
                            }

                            Popup {
                                id: overlayProof
                                parent: previewArea
                                width: Math.min(390, parent.width - 32)
                                height: 172
                                x: Math.max(16, (parent.width - width) / 2)
                                y: Math.max(52, (parent.height - height) / 2)
                                padding: 0
                                modal: false
                                focus: true
                                closePolicy: Popup.NoAutoClose
                                popupType: Popup.Item

                                background: Rectangle {
                                    color: "#f2ffd84d"
                                    radius: 12
                                    border.color: "#ffe066"
                                    border.width: 2
                                }

                                contentItem: Column {
                                    spacing: Theme.space3
                                    anchors.fill: parent
                                    anchors.margins: Theme.space5
                                    // Verify fixture only (C15): name it so the object is not
                                    // an anonymous focus stop in the evidence walk. Popup is
                                    // not an Item, so the role/name live on its content.
                                    Accessible.role: Accessible.Dialog
                                    Accessible.name: qsTr("Preview overlay proof")
                                    Accessible.description: qsTr("Verify fixture; not product UI.")

                                    Text {
                                        text: "QML Popup over shared texture"
                                        color: "#111111"
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontHeading
                                        font.bold: true
                                    }
                                    Text {
                                        width: parent.width
                                        text: "Same Qt Quick scene graph as the imported "
                                              + "BGRA8 D3D11 texture. No child-HWND airspace hole."
                                        color: "#1b1b1b"
                                        font.family: Theme.uiFont
                                        font.pixelSize: Theme.fontTable
                                        wrapMode: Text.WordWrap
                                    }
                                    Rectangle {
                                        width: 146
                                        height: 32
                                        radius: 8
                                        color: "#1b5e20"
                                        Text {
                                            anchors.centerIn: parent
                                            text: "INSIDE QML"
                                            color: "#ffffff"
                                            font.family: Theme.uiFont
                                            font.pixelSize: Theme.fontMeta
                                            font.bold: true
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // --------------------------------------------------- vertical wedge
                    // The mockup's PVW screen cannot exist here: there is no second
                    // feed and a second TextureItem would be a second consumer of the
                    // programme texture. So the wedge is a vector schematic of the
                    // vertical target (9:16 outline with the 16:9 program band), sized
                    // from the plan's canvas when verticalBridge is up. The build-only
                    // captions ("9:16 target" / the canvas px) are gone: the mockup
                    // shows the PVW tag and nothing else.
                    ColumnLayout {
                        id: wedge
                        // The wedge is a schematic of the vertical target beside the 16:9
                        // program. On the real vertical canvas the program IS that frame,
                        // so the schematic would be a drawing of the thing next to it.
                        visible: root.pvwVisible
                        // `.duo`'s second track is 72 px, bottom-aligned with the program
                        // screen (`align-items:end`, ui-studio-v4.html:84). The track is
                        // text-scale aware: its own tag and Fade key are text, so a fixed
                        // 72 px elided them at 200 %.
                        Layout.preferredWidth: Theme.scaled(72)
                        Layout.maximumWidth: Theme.scaled(72)
                        Layout.alignment: Qt.AlignBottom
                        // `.duo{align-items:end}` aligns the wedge with the program
                        // screen, not the stage: the 16:9 screen is centred in its
                        // slot, so mirror that slack at the bottom.
                        Layout.bottomMargin: Math.max(0, Math.round(
                                                         (screenSlot.height - previewArea.height) / 2))
                        // `.wedge{display:grid;gap:6px}` (ui-studio-v4.html:92).
                        spacing: 6

                        // 9:16 at the 72 px track is 128 px tall. On a short stage the
                        // frame keeps its aspect and both sides give way, so the Fade key
                        // never leaves the row.
                        readonly property real screenHeight: Math.max(0, Math.min(Theme.scaled(72) * 16 / 9,
                                                                                stage.height - wedge.spacing - Theme.scaled(24)))
                        readonly property real screenWidth: screenHeight * 9 / 16

                        // `.scr.pvw{aspect-ratio:9/16;border:1px solid rgba(255,192,77,.55)}`
                        // (ui-studio-v4.html:85,90): the 9:16 outline at the program
                        // screen's 8 px radius, 1 px --warn at 55 %.
                        Rectangle {
                            id: pvwScreen
                            Layout.preferredWidth: wedge.screenWidth
                            Layout.preferredHeight: wedge.screenHeight
                            Layout.alignment: Qt.AlignHCenter
                            radius: Theme.radiusControl
                            color: Theme.bg
                            border.width: 1
                            border.color: Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g,
                                                  Theme.mockWarn.b, 0.55)
                            clip: true

                            HoverHandler { id: pvwHover }

                            // Where the 16:9 program sits inside a 9:16 frame.
                            Rectangle {
                                anchors.verticalCenter: parent.verticalCenter
                                width: parent.width
                                height: width * 9 / 16
                                color: "transparent"
                                border.width: Theme.borderWidth
                                border.color: Theme.border
                            }

                            // `.scr.pvw .tag{color:var(--warn)}` (ui-studio-v4.html:89,91):
                            // bare 9 px mono at 8/6, no pill.
                            Text {
                                anchors.left: parent.left
                                anchors.top: parent.top
                                anchors.leftMargin: 8
                                anchors.topMargin: 6
                                text: qsTr("PVW")
                                color: Theme.mockWarn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.letterSpacing: 0.9

                                Accessible.role: Accessible.StaticText
                                Accessible.name: qsTr("Vertical preview target")
                            }

                            // The live vertical ring replaces the placeholder; while it
                            // is paused the reason is the engine's own string.
                            Text {
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.bottom: parent.bottom
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                anchors.bottomMargin: 8
                                visible: !root.verticalCanvas
                                text: root.verticalDockOpen
                                      ? qsTr("Vertical preview in dock")
                                      : qsTr("No vertical output")
                                Accessible.description: verticalPreview.reasonText
                                color: Theme.muted
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.letterSpacing: 0.5
                                horizontalAlignment: Text.AlignHCenter
                                wrapMode: Text.WordWrap
                                Accessible.ignored: true
                            }
                        }

                        // `.btn.pri` under the wedge (ui-studio-v4.html:218): 24 px, 10 px
                        // label. Owner D2, empty state: the pane consumes ONE program ring
                        // and there is no live PVW feed, so the T-bar key is disabled
                        // rather than wired to an invented action.
                        Item {
                            Layout.fillWidth: true
                            // 24 px at 100 %; the label is text, so the key follows it
                            // (200 % text elided inside a fixed 24 px key).
                            Layout.preferredHeight: Theme.scaled(24)

                            HoverHandler { id: fadeHover }

                            FerrousButton {
                                anchors.fill: parent
                                implicitHeight: Theme.scaled(24)
                                accent: true
                                enabled: false
                                font.pixelSize: Theme.fontMeta
                                text: qsTr("Fade \u2192")

                                // A disabled key: name + the reason it cannot act.
                                Accessible.name: qsTr("Fade the preview to program")
                                Accessible.description: qsTr("Studio Mode is off: the preview shows the vertical target, not a second feed")
                            }

                            FerrousToolTip {
                                text: qsTr("Studio Mode is off: the preview shows the vertical target, not a second feed")
                                shown: fadeHover.hovered && !verifyMode
                            }
                        }

                        FerrousToolTip {
                            text: view.verticalKnown ? qsTr("Vertical target %1 × %2. The program is 16:9; the Vertical canvas places sources for this frame.").arg(view.verticalWidth).arg(view.verticalHeight) : qsTr("Vertical target, 9:16. The program is 16:9; the Vertical canvas places sources for this frame.")
                            shown: pvwHover.hovered && !verifyMode
                        }
                    }

                    // ------------------------------------------- studio pane (16:9 PVW)
                    // Studio mode's preview target. The engine composes the preview scene and
                    // publishes it on the "preview" shared ring; StudioTextureItem imports that
                    // texture on Qt's own D3D11 device (the same fence protocol as the program and
                    // vertical panes: no read-back, no copy, no second render). It takes the 9:16
                    // wedge's slot while Studio mode is on; the wedge returns when it is off.
                    ColumnLayout {
                        id: studioPane
                        objectName: "studioPane"
                        visible: root.studioPaneVisible
                        Layout.preferredWidth: Math.round(stage.width * 0.34)
                        Layout.maximumWidth: Math.round(stage.width * 0.34)
                        Layout.alignment: Qt.AlignBottom
                        // `.duo{align-items:end}`: align the pane with the program screen, not the
                        // stage, mirroring the wedge's slack at the bottom.
                        Layout.bottomMargin: Math.max(0, Math.round(
                                                         (screenSlot.height - previewArea.height) / 2))
                        spacing: 6

                        Rectangle {
                            id: studioScreen
                            Layout.fillWidth: true
                            Layout.preferredHeight: Math.round(width * 9 / 16)
                            radius: Theme.radiusControl
                            color: Theme.bg
                            border.width: 1
                            border.color: Qt.rgba(Theme.mockWarn.r, Theme.mockWarn.g,
                                                  Theme.mockWarn.b, 0.55)
                            clip: true

                            Accessible.role: Accessible.Graphic
                            Accessible.name: qsTr("Studio preview")
                            Accessible.description: studioBridge.live
                                                    ? qsTr("Live preview scene, %1 by %2.")
                                                          .arg(studioBridge.width)
                                                          .arg(studioBridge.height)
                                                    : (studioBridge.reason !== ""
                                                       ? studioBridge.reason
                                                       : qsTr("Waiting for the preview."))

                            StudioTextureItem {
                                anchors.fill: parent
                                controller: studioBridge
                            }

                            // No texture yet (off, unavailable, recovering, stalled): the engine's
                            // own reason, never an invented state.
                            Text {
                                anchors.centerIn: parent
                                width: Math.min(parent.width - 16, 240)
                                visible: !studioBridge.live
                                text: studioBridge.reason !== "" ? studioBridge.reason
                                                                 : qsTr("Waiting for the preview\u2026")
                                color: Theme.muted
                                font.family: Theme.uiFont
                                font.pixelSize: Theme.fontMeta
                                wrapMode: Text.WordWrap
                                horizontalAlignment: Text.AlignHCenter
                                lineHeight: Theme.leadingMeta
                                lineHeightMode: Text.FixedHeight
                                Accessible.ignored: true
                            }

                            Text {
                                anchors.left: parent.left
                                anchors.top: parent.top
                                anchors.leftMargin: 8
                                anchors.topMargin: 6
                                text: qsTr("PVW")
                                color: Theme.mockWarn
                                font.family: Theme.monoFont
                                font.pixelSize: Theme.fontMicro
                                font.letterSpacing: 0.9

                                Accessible.role: Accessible.StaticText
                                Accessible.name: qsTr("Studio preview target")
                            }
                        }

                        // Preview-scene selector: the engine's collection, by name. The state poll
                        // keeps `currentIndex` on the engine's preview scene, so a take (which
                        // swaps preview and program) is visible here too.
                        FerrousCombo {
                            id: studioSceneCombo
                            Layout.fillWidth: true
                            compact: true
                            model: engineBridge.scenes
                            textRole: "name"
                            // Assigned by the state poll below, never bound: a user pick must not
                            // be clobbered by a stale binding.
                            currentIndex: -1
                            enabled: studioBridge.enabled
                            Accessible.name: qsTr("Preview scene")
                            Accessible.description: studioBridge.enabled
                                                    ? qsTr("The scene the preview pane shows and Fade takes to program.")
                                                    : (studioBridge.reason !== ""
                                                       ? studioBridge.reason
                                                       : qsTr("Studio mode is off."))
                            onActivated: function (index) {
                                const scenes = engineBridge.scenes
                                if (index >= 0 && index < scenes.length)
                                    studioBridge.setPreviewScene(String(scenes[index].name))
                            }
                        }

                        Connections {
                            target: studioBridge
                            function onStateChanged() {
                                const index = studioBridge.previewIndex
                                if (index >= 0 && studioSceneCombo.currentIndex !== index)
                                    studioSceneCombo.currentIndex = index
                                // The engine is authoritative for the toggle's latched state.
                                if (studioChip.checked !== studioBridge.enabled)
                                    studioChip.checked = studioBridge.enabled
                            }
                        }

                        // The take key: enabled only while the engine has studio mode on and can
                        // show the preview. Disabled reasons are the engine's own text.
                        FerrousButton {
                            Layout.fillWidth: true
                            implicitHeight: Theme.scaled(24)
                            accent: true
                            text: qsTr("Fade \u2192")
                            enabled: studioBridge.enabled && studioBridge.available
                                     && !studioBridge.recovering
                            font.pixelSize: Theme.fontMeta
                            onClicked: studioBridge.take()

                            Accessible.name: qsTr("Fade the preview to program")
                            Accessible.description: !studioBridge.enabled
                                                    ? qsTr("Studio mode is off.")
                                                    : !studioBridge.available
                                                      ? (studioBridge.reason !== ""
                                                         ? studioBridge.reason
                                                         : qsTr("The engine cannot show a studio preview."))
                                                    : studioBridge.recovering
                                                      ? qsTr("The GPU is rebuilding; the take waits until it recovers.")
                                                      : qsTr("Moves the preview scene to program and the old program to preview.")
                        }

                        FerrousToolTip {
                            text: studioBridge.enabled
                                          ? qsTr("Fade: the preview scene goes on air through the collection's transition")
                                          : (studioBridge.reason !== "" ? studioBridge.reason
                                                                        : qsTr("Studio mode is off"))
                            shown: studioHover.hovered && !verifyMode
                        }

                        HoverHandler { id: studioHover }
                    }
                }
            }

            // ------------------------------------------------------------- bar
            // The mockup's prevbar (`.prevbar`, ui-studio-v4.html:96,221-224): chips at
            // rest, not pills with plates. Snapshot is absent on purpose: the panel has
            // no snapshot path (the only capture entry point writes verify evidence into
            // the shots folder), and a dead action is worse than none.
            RowLayout {
                Layout.fillWidth: true
                spacing: 6                              // .prevbar gap: 6px (:96)

                // The chips wrap instead of running under the rate chip when the
                // text size doubles: the flow takes the slack the old spacer
                // held, so at 100 % every chip stays on one line in the same
                // place and the rate chip stays right-aligned.
                Flow {
                    Layout.fillWidth: true
                    Layout.preferredHeight: implicitHeight
                    spacing: 6

                    // Studio mode: the engine's preview/program pair (docs/wip/ui-parity/
                    // STUDIO-MODE.md). The latched state is the engine's `enabled`, synced by the
                    // state poll above; a refusal (CPU fallback, no preview target) opens the pane's
                    // notice with the engine's reason instead of doing nothing.
                    FerrousChip {
                        id: studioChip
                        text: qsTr("Studio mode")
                        // The engine's state poll is the source of truth; a click
                        // asks and the next poll confirms (or reports the refusal).
                        checked: studioBridge.enabled
                        onClicked: {
                            const wanted = !studioBridge.enabled
                            studioBridge.setEnabled(wanted)
                            // A refused enable says why through Main's toast; the toggle stays off.
                            if (wanted && !studioBridge.enabled) {
                                const why = studioBridge.reason !== ""
                                            ? studioBridge.reason
                                            : qsTr("Studio mode is unavailable on this engine")
                                root.studioUnavailable(why)
                            }
                        }
                        Accessible.name: qsTr("Studio mode")
                        Accessible.description: studioBridge.enabled
                                                ? qsTr("On. The 16:9 preview pane shows the preview scene; Fade takes it to program. Activates to turn Studio mode off.")
                                                : (studioBridge.available
                                                   ? qsTr("Off. Activates to turn on the 16:9 preview pane and the take key.")
                                                   : (studioBridge.reason !== ""
                                                      ? studioBridge.reason
                                                      : qsTr("Studio mode is unavailable on this engine.")))

                        HoverHandler { id: studioChipHover }
                        FerrousToolTip {
                            text: studioBridge.enabled
                                          ? qsTr("Studio mode on: preview scene beside the program")
                                          : (studioBridge.available
                                             ? qsTr("Studio mode off. Shows the preview scene beside the program.")
                                             : (studioBridge.reason !== "" ? studioBridge.reason
                                                                           : qsTr("Studio mode is unavailable on this engine")))
                            shown: studioChipHover.hovered && !verifyMode
                        }
                    }

                    // The chip owns `checked`: a two-way `checked: <state>` binding would be
                    // clobbered by the first click (the VerticalPanel comment's trap). The
                    // guide layer binds to the chip's own state instead.
                    FerrousChip {
                        id: safeAreaChip
                        text: view.mode === 2 ? qsTr("Safe area \u00b7 TikTok") : qsTr("Safe area")
                        checked: false
                        onClicked: checked = !checked
                        Accessible.name: qsTr("Safe area guides")
                        Accessible.description: view.mode === 2
                                                ? qsTr("Shows the TikTok LIVE zones over the 9:16 frame.")
                                                : qsTr("Shows the action-safe and title-safe rules.")

                        HoverHandler { id: safeHover }
                        FerrousToolTip {
                            text: view.mode === 2
                                          ? qsTr("TikTok LIVE zones: top chrome, bottom chrome, rail, comments")
                                          : qsTr("Action safe 90 % and title safe 80 %")
                            shown: safeHover.hovered && !verifyMode
                        }
                    }

                    FerrousChip {
                        id: gridChip
                        text: qsTr("Grid")
                        checked: false
                        onClicked: checked = !checked
                        Accessible.name: qsTr("Rule-of-thirds grid")

                        HoverHandler { id: gridHover }
                        FerrousToolTip {
                            text: qsTr("Rule-of-thirds grid over the program")
                            shown: gridHover.hovered && !verifyMode
                        }
                    }

                    // Crop mode for the canvas overlay: the selection's eight
                    // handles become the source's crop edges. One chip for both
                    // canvases; it follows whichever overlay is showing (the
                    // program's sources or the vertical plan's placements). Off
                    // for a group or a locked source (the engine refuses group
                    // crop).
                    FerrousChip {
                        id: cropChip
                        text: qsTr("Crop")
                        checked: false
                        enabled: root.cropAvailable
                        onClicked: checked = !checked
                        Accessible.name: qsTr("Crop mode")
                        Accessible.description: root.cropAvailable
                                                ? qsTr("Turns the selection handles into the source's crop edges. "
                                                       + "Key C in the canvas toggles it. Escape leaves the canvas.")
                                                : qsTr("Select an unlocked source with a known size to crop it. "
                                                       + "A group has no picture to crop; crop its members.")

                        HoverHandler { id: cropHover }
                        FerrousToolTip {
                            text: root.cropAvailable
                                  ? qsTr("Crop the selected source: drag the edges, clamped to the media")
                                  : qsTr("Select an unlocked source with a known size to crop it")
                            shown: cropHover.hovered && !verifyMode
                        }
                    }

                    FerrousChip {
                        text: qsTr("Snapshot")
                        Accessible.name: qsTr("Save a snapshot of the program")
                        Accessible.description: qsTr("Grabs the current program picture once and saves a "
                                                     + "PNG in Pictures/Ferrous Studio.")
                        onClicked: root.takeSnapshot()

                        HoverHandler { id: snapshotHover }
                        FerrousToolTip {
                            text: qsTr("Save the program view as a PNG in Pictures/Ferrous Studio")
                            shown: snapshotHover.hovered && !verifyMode
                        }
                    }
                }

                // Right-aligned status only when the transport is abnormal.
                Text {
                    visible: !(root.nativeFallback ? previewBridge.active
                                                   : sharedPreview.active)
                    text: root.nativeFallback ? previewBridge.statusText
                                              : sharedPreview.statusText
                    color: Theme.warn
                    font.family: Theme.uiFont
                    font.pixelSize: Theme.fontMeta
                    elide: Text.ElideRight
                    Layout.maximumWidth: 260
                }

                // The rate readout takes `.chip`'s plain metrics (ui-studio-v4.html:
                // 26-29) but stays a Rectangle, not a FerrousChip: it reports the
                // program rate and has no action, so it must not be a focus stop or
                // `.prevbar`'s rate chip (:223): "60.0 fps · 14.2 Mbps". The
                // bitrate segment is the live output's own text from the stats
                // model (record / stream / replay / vcam) and is simply absent
                // when nothing is running — the mockup's 14.2 is not invented.
                // A readout, not a button: chips with an action use FerrousChip,
                // the rate stays a plain Rectangle so it never enters the focus
                // chain or answers a press.
                Rectangle {
                    Layout.preferredHeight: Theme.scaled(22)
                    Layout.alignment: Qt.AlignVCenter
                    implicitWidth: rateLabel.implicitWidth + Theme.scaled(8) * 2
                    radius: Theme.pill(height)
                    color: "transparent"
                    border.width: Theme.borderWidth
                    border.color: Theme.border

                    Text {
                        id: rateLabel
                        anchors.centerIn: parent
                        text: (root.displayFps > 0.5
                               ? root.displayFps.toFixed(1) + " fps"
                               : qsTr("compositor idle"))
                              + (statsBridge.activeOutputBitrateText !== ""
                                 ? " \u00b7 " + statsBridge.activeOutputBitrateText : "")
                        color: root.displayFps > 0.5 ? Theme.muted : Theme.faint
                        font.family: Theme.monoFont
                        font.pixelSize: Theme.fontMeta
                        font.weight: Font.DemiBold
                        font.letterSpacing: 0.5
                        Accessible.role: Accessible.StaticText
                        Accessible.name: (root.displayFps > 0.5
                                          ? qsTr("Program %1 frames per second").arg(root.displayFps.toFixed(1))
                                          : qsTr("Compositor idle"))
                                         + (statsBridge.activeOutputBitrateText !== ""
                                            ? qsTr(", %1").arg(statsBridge.activeOutputBitrateText)
                                            : "")
                    }
                }
            }
        }
    }
}
