import QtQuick

// CanvasEditor — the one direct-manipulation overlay both canvases use
// (docs/wip/ui-parity/CANVAS-EDITING.md).
//
// The surface anchors it exactly over the aspect-correct picture rect and owns
// the model, the write path and the selection. This component owns only
// hit-testing, the handles, snapping, the guides and the gesture state.
//
// Inputs
//   canvasWidth/canvasHeight  the engine's canvas in pixels (program: the
//                             video size; vertical: the plan's canvas), so
//                             `fit = width / canvasWidth` converts view <-> canvas.
//   items                     draw order, bottom-most first. Each entry is
//                             { id, name, x, y, scaleX, scaleY, rotation,
//                               cropLeft, cropTop, cropRight, cropBottom,
//                               sourceWidth, sourceHeight, hasSize,
//                               visible, locked, isGroup }.
//                             `x`/`y` are canvas pixels of the top-left of the
//                             box; the box is
//                             (sourceWidth - cropLeft - cropRight) * scaleX wide
//                             (ferrous_core::Transform::output_size). Entries
//                             already include any group ancestry: the surface
//                             maps a committed canvas value back through the
//                             parent chain before it writes.
//   selectedId                the surface's selection. The overlay never writes
//                             it; it asks through selectionRequested/Cleared.
//   editable                  the whole surface is live (ring showing, no modal).
//   cropMode                  the surface's crop toggle.
//   integerPixels             true on the program (positions are canvas pixels),
//                             false on the vertical plan (keeps float precision).
//   minScale/maxScale         the surface's own scale limits (program matches the
//                             Properties rows, vertical the plan's rows).
//
// Outputs (one commit per gesture end or key press, never per mouse move)
//   moveCommitted(id, x, y)
//   resizeCommitted(id, x, y, scaleX, scaleY)
//   rotateCommitted(id, degrees)
//   cropCommitted(id, left, top, right, bottom)     crop in source pixels
//
// Crop contract: a left/top crop also moves the box so the kept picture stays
// where it was (OBS behaviour). The engine's box is anchored at x/y, so the
// surface must add `(left - oldLeft) * scaleX` to x and the same with scaleY to
// y when it persists a crop. The live draft in this component already applies
// that compensation, so what is dragged is what is committed.
//
// Accessibility: the selection is ONE Tab-reachable focus stop; its name is
// "Selected source, <name>, <n> by <m> pixels, at x, y" and its description
// names the keyboard alternatives. The eight handles are pointer targets only
// (each handle would add a stop per canvas to the mapped focus chain); the box
// description is their accessible explanation. Esc cancels a gesture and
// clears the selection.

Item {
    id: root

    // ------------------------------------------------------------- inputs
    property int canvasWidth: 1920
    property int canvasHeight: 1080
    property var items: []
    property real selectedId: -1
    property bool editable: true
    property bool cropMode: false
    property bool integerPixels: true
    property bool snapping: true
    property real minScale: 0.01
    property real maxScale: 16
    // A derived plan (the vertical canvas) uses `visible: false` to mean "the
    // plan leaves this source out of this canvas" and has no box at all for a
    // source that has not reported a size yet. Those are states of the
    // *placement*, not of the editor: with `editPlacements` the same box stays
    // hit-testable, so it can be selected, moved and brought back. The surface
    // draws it (the panel's row carries placeholderWidth/Height for a size-less
    // row); this overlay only gives it a real hit rect. Off by default, so the
    // program canvas keeps its rule that a hidden source is not hit-testable.
    property bool editPlacements: false
    // The source can take a placement off its plan (the Vertical dock hides it
    // through the bridge's staged setter). Draws the small x in the box header
    // and accepts Delete/Backspace. Off by default: Delete does nothing on the
    // program canvas.
    property bool removable: false

    // ------------------------------------------------------------ outputs
    signal moveCommitted(real id, real x, real y)
    signal resizeCommitted(real id, real x, real y, real scaleX, real scaleY)
    signal rotateCommitted(real id, real degrees)
    signal cropCommitted(real id, real left, real top, real right, real bottom)
    signal selectionRequested(real id)
    signal selectionCleared()
    // The owner asked for this placement to come off the canvas (the x in the
    // header or Delete/Backspace). The surface decides what that means; the
    // vertical one stages `visible: false`, so Apply still writes it.
    signal removeRequested(real id)
    // `C` in the surface: the surface owns the crop chip, so it decides.
    signal cropModeRequested(bool on)

    // ------------------------------------------------------------ metrics
    readonly property int handlePx: Math.max(6, Theme.scaled(7))
    readonly property int handleHitPx: Math.max(8, Theme.scaled(10))
    readonly property int rotateGapPx: Theme.scaled(22)
    // The x in the box header (and its hit rect): one small square, inset from
    // the top-right corner so the top-right resize handle keeps its own target.
    readonly property int removePx: Math.max(12, Theme.scaled(14))
    readonly property int removeInset: Math.max(4, Theme.scaled(5))
    readonly property int guidePx: Theme.borderWidth
    // 1 canvas pixel, the spec's snap threshold.
    readonly property real snapPx: 1

    readonly property real fit: Math.max(0.000001, Math.min(
        width / Math.max(1, canvasWidth), height / Math.max(1, canvasHeight)))
    readonly property real originX: (width - canvasWidth * fit) / 2
    readonly property real originY: (height - canvasHeight * fit) / 2

    // ------------------------------------------------------------ gesture state
    // The live draft is a whole item copy (a fresh object per move: QML does not
    // notify on nested writes) drawn instead of the model until the commit.
    property var draft: null
    property string gesture: ""
    property string handleName: ""
    property var gestureStart: null
    property real guideX: NaN
    property real guideY: NaN
    property int modifiers: 0

    readonly property var selectedItem: itemById(selectedId)
    readonly property var effectiveItem: draft !== null ? draft : selectedItem
    readonly property var shownBox: effectiveItem !== null ? boxOf(effectiveItem) : null
    readonly property bool cropActive: cropMode && canCrop(selectedItem)
    readonly property bool cropAvailable: canCrop(selectedItem)
    readonly property bool handlesVisible: editable && effectiveItem !== null
                                           && effectiveItem.locked !== true
                                           && hasSize(effectiveItem)
    // The selection is drawn for a placeholder box too (a plan row whose source
    // has no size yet): it is draggable, just not resizable.
    readonly property bool boxVisible: editable && effectiveItem !== null
                                       && shownBox !== null
                                       && (shownBox.hasSize || shownBox.placeholder)
    // The x needs room inside the box, or it would cover the whole thing and the
    // box could not be dragged any more: below that the row's Remove and the
    // Delete key are the affordances.
    readonly property bool removeVisible: boxVisible && removable && cropActive === false
                                          && shownBox !== null
                                          && shownBox.w * root.fit >= root.removePx
                                             + root.removeInset * 3
                                          && shownBox.h * root.fit >= root.removePx
                                             + root.removeInset * 2
    readonly property bool rotateVisible: handlesVisible && cropActive === false
                                          && canRotate(effectiveItem)
    // The rotation handle sits above the box, but a box against the top edge has
    // no room there: it moves just inside the top edge instead, so it is always
    // reachable (the stem shortens with it).
    readonly property real rotateOffsetView: {
        if (root.shownBox === null)
            return -root.rotateGapPx
        const topView = root.originY + root.shownBox.y * root.fit
        if (topView < root.rotateGapPx + 2)
            return Math.min(root.shownBox.h * root.fit / 2, root.rotateGapPx)
        return -root.rotateGapPx
    }

    // ------------------------------------------------------------ geometry
    function itemById(id) {
        const list = root.items
        for (let i = 0; i < list.length; ++i) {
            if (list[i] !== null && list[i] !== undefined
                    && Number(list[i].id) === Number(id))
                return list[i]
        }
        return null
    }

    function hasSize(item) {
        return item !== null && item !== undefined
               && (item.hasSize === true
                   || (Number(item.sourceWidth) > 0 && Number(item.sourceHeight) > 0))
    }

    // A plan row whose source has not reported a size yet. The surface that
    // owns the plan gives it the box to draw (placeholderWidth/Height); this
    // overlay uses the same rect for hit-testing and for the selection, so the
    // owner can move a placement before its picture exists. Nothing is written
    // but x/y: resize, rotate and crop stay refused until a real size arrives.
    function isPlaceholder(item) {
        return root.editPlacements && item !== null && item !== undefined
               && !hasSize(item)
               && Number(item.placeholderWidth) > 0 && Number(item.placeholderHeight) > 0
    }

    function canEdit(item) {
        return root.editable && item !== null && item !== undefined
               && item.locked !== true
    }

    function canRotate(item) {
        return canEdit(item) && item.isGroup !== true && hasSize(item)
    }

    function canCrop(item) {
        return canEdit(item) && item.isGroup !== true && hasSize(item)
    }

    // The canvas-space box of one model entry.
    function boxOf(item) {
        if (item === null || item === undefined)
            return null
        const left = Number(item.cropLeft || 0)
        const top = Number(item.cropTop || 0)
        const right = Number(item.cropRight || 0)
        const bottom = Number(item.cropBottom || 0)
        const sized = hasSize(item)
        const placeholder = !sized && isPlaceholder(item)
        const baseW = sized ? Math.max(0, Number(item.sourceWidth || 0) - left - right)
                            : (placeholder ? Number(item.placeholderWidth) : 0)
        const baseH = sized ? Math.max(0, Number(item.sourceHeight || 0) - top - bottom)
                            : (placeholder ? Number(item.placeholderHeight) : 0)
        const sx = Number(item.scaleX !== undefined ? item.scaleX : 1)
        const sy = Number(item.scaleY !== undefined ? item.scaleY : 1)
        const w = placeholder ? baseW : baseW * sx
        const h = placeholder ? baseH : baseH * sy
        const x = Number(item.x || 0)
        const y = Number(item.y || 0)
        return {
            x: x,
            y: y,
            w: w,
            h: h,
            cx: x + w / 2,
            cy: y + h / 2,
            rot: Number(item.rotation || 0),
            hasSize: sized,
            placeholder: placeholder,
            baseW: baseW,
            baseH: baseH,
            sx: sx,
            sy: sy
        }
    }

    function draftFrom(item) {
        return {
            id: Number(item.id),
            name: String(item.name !== undefined ? item.name : ""),
            x: Number(item.x || 0),
            y: Number(item.y || 0),
            scaleX: Number(item.scaleX !== undefined ? item.scaleX : 1),
            scaleY: Number(item.scaleY !== undefined ? item.scaleY : 1),
            rotation: Number(item.rotation || 0),
            cropLeft: Number(item.cropLeft || 0),
            cropTop: Number(item.cropTop || 0),
            cropRight: Number(item.cropRight || 0),
            cropBottom: Number(item.cropBottom || 0),
            sourceWidth: Number(item.sourceWidth || 0),
            sourceHeight: Number(item.sourceHeight || 0),
            // A placeholder box survives the drag: the draft is what is drawn
            // and what boxOf() measures until the commit.
            placeholderWidth: Number(item.placeholderWidth || 0),
            placeholderHeight: Number(item.placeholderHeight || 0),
            hasSize: hasSize(item),
            isGroup: item.isGroup === true,
            locked: item.locked === true,
            visible: item.visible !== false
        }
    }

    // Rotate a canvas point back into the box's own (unrotated) frame.
    function unrotatePoint(rot, cx, cy, px, py) {
        const a = -rot * Math.PI / 180
        const c = Math.cos(a)
        const s = Math.sin(a)
        const dx = px - cx
        const dy = py - cy
        return {
            x: cx + dx * c - dy * s,
            y: cy + dx * s + dy * c
        }
    }

    // Canvas point relative to the box's unrotated top-left corner.
    function localOf(box, px, py) {
        const p = unrotatePoint(box.rot, box.cx, box.cy, px, py)
        return {
            x: p.x - box.x,
            y: p.y - box.y
        }
    }

    function toCanvas(vx, vy) {
        return {
            x: (vx - root.originX) / root.fit,
            y: (vy - root.originY) / root.fit
        }
    }

    // ------------------------------------------------------------ hit testing
    function itemAt(cx, cy) {
        const list = root.items
        for (let i = list.length - 1; i >= 0; --i) {
            const item = list[i]
            if (item === null || item === undefined)
                continue
            // A derived plan's `visible: false` is "left out of this canvas",
            // not "not there": the surface draws it faded and it has to stay
            // draggable, or the owner can never bring it back into frame.
            if (!root.editPlacements
                    && (item.visible === false || item.effectiveVisible === false))
                continue
            if (item.locked === true)
                continue
            const box = root.boxOf(item)
            if (box === null)
                continue
            if (!box.hasSize && !box.placeholder) {
                // A size-less item is its placement dot (a plan row with no
                // placeholder box, i.e. the program canvas).
                const tol = root.handleHitPx / root.fit
                if (Math.abs(cx - box.x) <= tol && Math.abs(cy - box.y) <= tol)
                    return item
                continue
            }
            const p = unrotatePoint(box.rot, box.cx, box.cy, cx, cy)
            if (p.x >= box.x && p.x <= box.x + box.w
                    && p.y >= box.y && p.y <= box.y + box.h)
                return item
        }
        return null
    }

    // The x is the same rect in the drawn selection and in the hit test: inset
    // from the box's own top-right corner (in the box's unrotated frame), in
    // canvas pixels.
    function removeRectX(box) {
        if (box === null || box.w <= 0)
            return 0
        return Math.max(0, box.w - (root.removePx + root.removeInset) / root.fit)
    }

    function removeHit(vx, vy) {
        if (!root.removeVisible || root.shownBox === null)
            return false
        const p = root.localOf(root.shownBox, root.toCanvas(vx, vy).x, root.toCanvas(vx, vy).y)
        const x0 = root.removeRectX(root.shownBox)
        const y0 = root.removeInset / root.fit
        const size = root.removePx / root.fit
        return p.x >= x0 && p.x <= x0 + size && p.y >= y0 && p.y <= y0 + size
    }

    // Handle centres in the selection item's own (unrotated) view space.
    function handleFraction(name) {
        switch (name) {
        case "tl": return [0, 0]
        case "t": return [0.5, 0]
        case "tr": return [1, 0]
        case "r": return [1, 0.5]
        case "br": return [1, 1]
        case "b": return [0.5, 1]
        case "bl": return [0, 1]
        case "l": return [0, 0.5]
        default: return [0.5, 0.5]
        }
    }

    // The handle under a view-space pointer, or "".
    function handleAt(vx, vy) {
        if (!root.handlesVisible)
            return ""
        const box = root.shownBox
        if (box === null)
            return ""
        const p = root.localOf(box, root.toCanvas(vx, vy).x, root.toCanvas(vx, vy).y)
        const tol = root.handleHitPx / root.fit
        const names = ["tl", "t", "tr", "r", "br", "b", "bl", "l"]
        for (let i = 0; i < names.length; ++i) {
            const f = root.handleFraction(names[i])
            if (Math.abs(p.x - f[0] * box.w) <= tol
                    && Math.abs(p.y - f[1] * box.h) <= tol)
                return names[i]
        }
        if (root.rotateVisible) {
            const gap = root.rotateOffsetView / root.fit
            if (Math.abs(p.x - box.w / 2) <= tol
                    && Math.abs(p.y - gap) <= tol)
                return "rot"
        }
        return ""
    }

    // -------------------------------------------------------------- snapping
    // Canvas edges/centre plus every other visible item's left/centre/right and
    // top/middle/bottom, in canvas pixels. The surface's `items` list is the
    // candidate set, so it decides what moves with the selection.
    function snapLines() {
        const xs = [0, root.canvasWidth / 2, root.canvasWidth]
        const ys = [0, root.canvasHeight / 2, root.canvasHeight]
        const list = root.items
        for (let i = 0; i < list.length; ++i) {
            const item = list[i]
            if (item === null || item === undefined)
                continue
            if (Number(item.id) === Number(root.effectiveItem ? root.effectiveItem.id : -1))
                continue
            if (!root.editPlacements
                    && (item.visible === false || item.effectiveVisible === false))
                continue
            const box = root.boxOf(item)
            if (box === null || !box.hasSize)
                continue
            xs.push(box.x, box.x + box.w / 2, box.x + box.w)
            ys.push(box.y, box.y + box.h / 2, box.y + box.h)
        }
        return { x: xs, y: ys }
    }

    // Returns {dx, dy, gx, gy}: the adjusted delta and the guide line (NaN off).
    function snapMove(box, dx, dy) {
        if (!root.snapping || (root.modifiers & Qt.AltModifier) !== 0)
            return { dx: dx, dy: dy, gx: NaN, gy: NaN }
        const lines = root.snapLines()
        const x = box.x + dx
        const y = box.y + dy
        const edgesX = [x, x + box.w / 2, x + box.w]
        const edgesY = [y, y + box.h / 2, y + box.h]
        let bestX = NaN
        let deltaX = 0
        let distanceX = root.snapPx + 1
        let bestY = NaN
        let deltaY = 0
        let distanceY = root.snapPx + 1
        for (let i = 0; i < lines.x.length; ++i) {
            for (let e = 0; e < edgesX.length; ++e) {
                const d = lines.x[i] - edgesX[e]
                if (Math.abs(d) <= root.snapPx && Math.abs(d) < Math.abs(distanceX)) {
                    distanceX = d
                    deltaX = d
                    bestX = lines.x[i]
                }
            }
        }
        for (let i = 0; i < lines.y.length; ++i) {
            for (let e = 0; e < edgesY.length; ++e) {
                const d = lines.y[i] - edgesY[e]
                if (Math.abs(d) <= root.snapPx && Math.abs(d) < Math.abs(distanceY)) {
                    distanceY = d
                    deltaY = d
                    bestY = lines.y[i]
                }
            }
        }
        return {
            dx: dx + deltaX,
            dy: dy + deltaY,
            gx: bestX,
            gy: bestY
        }
    }

    // ------------------------------------------------------------- gestures
    function pressAt(vx, vy, mods) {
        if (!root.editable)
            return
        root.modifiers = mods
        root.forceActiveFocus()
        // The x first: a small box would otherwise spend the press on a handle
        // or on the move gesture under it.
        if (root.removeHit(vx, vy)) {
            const target = root.shownBox !== null ? root.effectiveItem : null
            if (target !== null && root.canEdit(target))
                root.removeRequested(Number(target.id))
            return
        }
        const handle = root.handleAt(vx, vy)
        if (handle !== "") {
            root.beginGesture(handle, vx, vy, root.selectedItem)
            return
        }
        const p = root.toCanvas(vx, vy)
        const hit = root.itemAt(p.x, p.y)
        if (hit === null) {
            root.selectionCleared()
            return
        }
        if (Number(hit.id) !== Number(root.selectedId))
            root.selectionRequested(Number(hit.id))
        if (!root.canEdit(hit))
            return
        root.beginGesture("", vx, vy, hit)
    }

    function beginGesture(handle, vx, vy, item) {
        if (item === null || item === undefined)
            return
        const box = root.boxOf(item)
        if (box === null)
            return
        const p = root.toCanvas(vx, vy)
        let kind = "move"
        if (handle === "rot")
            kind = "rotate"
        else if (handle !== "")
            kind = root.cropActive ? "crop" : "resize"
        if (kind === "rotate" && !root.canRotate(item))
            return
        if (kind === "crop" && !root.canCrop(item))
            return
        if (kind === "resize" && !root.hasSize(item))
            return
        const crop = [Number(item.cropLeft || 0), Number(item.cropTop || 0),
                      Number(item.cropRight || 0), Number(item.cropBottom || 0)]
        root.gestureStart = {
            handle: handle,
            item: item,
            box: box,
            x: box.x,
            y: box.y,
            w: box.w,
            h: box.h,
            rot: box.rot,
            crop: crop,
            px: p.x,
            py: p.y,
            local: root.localOf(box, p.x, p.y),
            moved: false
        }
        root.gesture = kind
        root.handleName = handle
        root.guideX = NaN
        root.guideY = NaN
        root.draft = root.draftFrom(item)
    }

    function updateAt(vx, vy, mods) {
        const start = root.gestureStart
        if (start === null)
            return
        root.modifiers = mods
        const p = root.toCanvas(vx, vy)
        if (Math.abs(p.x - start.px) > 0.01 || Math.abs(p.y - start.py) > 0.01)
            start.moved = true
        if (root.gesture === "move")
            root.updateMove(p, start)
        else if (root.gesture === "resize")
            root.updateResize(p, start)
        else if (root.gesture === "rotate")
            root.updateRotate(p, start)
        else if (root.gesture === "crop")
            root.updateCrop(p, start)
    }

    function updateMove(p, start) {
        const snapped = root.snapMove(start.box, p.x - start.px, p.y - start.py)
        root.guideX = snapped.gx
        root.guideY = snapped.gy
        const next = root.draftFrom(start.item)
        next.x = start.x + snapped.dx
        next.y = start.y + snapped.dy
        root.draft = next
    }

    function updateResize(p, start) {
        const fractions = root.handleFraction(start.handle)
        const hx = fractions[0]
        const hy = fractions[1]
        const ax = 1 - hx
        const ay = 1 - hy
        const radians = start.rot * Math.PI / 180
        const ux = Math.cos(radians)
        const uy = Math.sin(radians)
        const vx = -Math.sin(radians)
        const vy = Math.cos(radians)
        // The opposite side stays where it is; the box grows away from it.
        const anchorX = start.box.cx + ux * (ax - 0.5) * start.w
                        + vx * (ay - 0.5) * start.h
        const anchorY = start.box.cy + uy * (ax - 0.5) * start.w
                        + vy * (ay - 0.5) * start.h
        const dx = p.x - anchorX
        const dy = p.y - anchorY
        let w = start.w
        let h = start.h
        let widthFromPointer = false
        let heightFromPointer = false
        if (hx !== 0.5) {
            w = (dx * ux + dy * uy) * (hx - ax)
            widthFromPointer = true
        }
        if (hy !== 0.5) {
            h = (dx * vx + dy * vy) * (hy - ay)
            heightFromPointer = true
        }
        const shift = (root.modifiers & Qt.ShiftModifier) !== 0
        const aspect = start.h > 0.0001 ? start.w / start.h : 1
        if (shift && widthFromPointer && heightFromPointer) {
            // The axis that moved more drives the aspect.
            const dw = start.w > 0.0001 ? Math.abs(w / start.w - 1) : 0
            const dh = start.h > 0.0001 ? Math.abs(h / start.h - 1) : 0
            if (dw >= dh)
                h = w / aspect
            else
                w = h * aspect
        } else if (shift && widthFromPointer) {
            h = w / aspect
        } else if (shift && heightFromPointer) {
            w = h * aspect
        }
        const baseW = start.box.baseW
        const baseH = start.box.baseH
        const minW = baseW > 0 ? baseW * root.minScale : 1
        const maxW = baseW > 0 ? baseW * root.maxScale : 1
        const minH = baseH > 0 ? baseH * root.minScale : 1
        const maxH = baseH > 0 ? baseH * root.maxScale : 1
        w = Math.max(minW, Math.min(maxW, w))
        h = Math.max(minH, Math.min(maxH, h))
        if (start.item.isGroup === true) {
            // A group's scale must stay uniform (the engine refuses the rest).
            let factor = 1
            if (widthFromPointer && heightFromPointer)
                factor = Math.sqrt(Math.max(0.000001,
                                            (w / baseW) * (h / baseH)))
            else if (widthFromPointer)
                factor = w / baseW
            else if (heightFromPointer)
                factor = h / baseH
            w = baseW * factor
            h = baseH * factor
        }
        const cx = anchorX + ux * (hx - ax) * w / 2 + vx * (hy - ay) * h / 2
        const cy = anchorY + uy * (hx - ax) * w / 2 + vy * (hy - ay) * h / 2
        const next = root.draftFrom(start.item)
        next.x = cx - w / 2
        next.y = cy - h / 2
        next.scaleX = baseW > 0 ? w / baseW : next.scaleX
        next.scaleY = baseH > 0 ? h / baseH : next.scaleY
        root.draft = next
    }

    function updateRotate(p, start) {
        const a0 = Math.atan2(start.py - start.box.cy, start.px - start.box.cx)
        const a1 = Math.atan2(p.y - start.box.cy, p.x - start.box.cx)
        let degrees = start.rot + (a1 - a0) * 180 / Math.PI
        if ((root.modifiers & Qt.ShiftModifier) !== 0)
            degrees = Math.round(degrees / 15) * 15
        else
            degrees = Math.round(degrees * 10) / 10
        const next = root.draftFrom(start.item)
        next.rotation = degrees
        root.draft = next
    }

    function updateCrop(p, start) {
        const fractions = root.handleFraction(start.handle)
        const hx = fractions[0]
        const hy = fractions[1]
        const local = root.localOf(start.box, p.x, p.y)
        const dlocX = local.x - start.local.x
        const dlocY = local.y - start.local.y
        const sx = start.box.sx !== 0 ? start.box.sx : 1
        const sy = start.box.sy !== 0 ? start.box.sy : 1
        const srcW = Number(start.item.sourceWidth || 0)
        const srcH = Number(start.item.sourceHeight || 0)
        const minKeep = 1
        let left = start.crop[0]
        let top = start.crop[1]
        let right = start.crop[2]
        let bottom = start.crop[3]
        if (hx === 0)
            left = start.crop[0] + dlocX / sx
        else if (hx === 1)
            right = start.crop[2] - dlocX / sx
        if (hy === 0)
            top = start.crop[1] + dlocY / sy
        else if (hy === 1)
            bottom = start.crop[3] - dlocY / sy
        left = Math.max(0, Math.min(left, Math.max(0, srcW - right - minKeep)))
        right = Math.max(0, Math.min(right, Math.max(0, srcW - left - minKeep)))
        top = Math.max(0, Math.min(top, Math.max(0, srcH - bottom - minKeep)))
        bottom = Math.max(0, Math.min(bottom, Math.max(0, srcH - top - minKeep)))
        const next = root.draftFrom(start.item)
        next.cropLeft = left
        next.cropTop = top
        next.cropRight = right
        next.cropBottom = bottom
        // Keep the kept picture still: the box follows a left/top crop.
        next.x = start.x + (left - start.crop[0]) * sx
        next.y = start.y + (top - start.crop[1]) * sy
        root.draft = next
    }

    // Commit (or cancel) the active gesture.
    function endAt(commit) {
        const start = root.gestureStart
        const kind = root.gesture
        const draft = root.draft
        const moved = start !== null && start.moved
        root.gesture = ""
        root.handleName = ""
        root.guideX = NaN
        root.guideY = NaN
        root.gestureStart = null
        root.draft = null
        if (start === null || draft === null || !commit || !moved)
            return
        const id = Number(draft.id)
        if (kind === "move") {
            root.moveCommitted(id, root.quantized(draft.x), root.quantized(draft.y))
        } else if (kind === "resize") {
            root.resizeCommitted(id, root.quantized(draft.x), root.quantized(draft.y),
                                 root.clampedScale(draft.scaleX),
                                 root.clampedScale(draft.scaleY))
        } else if (kind === "rotate") {
            root.rotateCommitted(id, root.wrappedAngle(draft.rotation))
        } else if (kind === "crop") {
            root.cropCommitted(id, Math.round(draft.cropLeft), Math.round(draft.cropTop),
                               Math.round(draft.cropRight), Math.round(draft.cropBottom))
        }
    }

    function quantized(value) {
        return root.integerPixels ? Math.round(value)
                                  : Math.round(value * 1000) / 1000
    }

    function clampedScale(value) {
        const clamped = Math.max(root.minScale, Math.min(root.maxScale, value))
        return Math.round(clamped * 10000) / 10000
    }

    function wrappedAngle(value) {
        const wrapped = ((value % 360) + 540) % 360 - 180
        return Math.round(wrapped * 10) / 10
    }

    // ------------------------------------------------------------- keyboard
    // Discrete actions commit immediately: one write per key press, never a
    // per-frame stream, and there is no timer in this component.
    function nudge(dx, dy) {
        const item = root.effectiveItem
        if (!root.canEdit(item))
            return
        const box = root.boxOf(item)
        root.moveCommitted(Number(item.id), root.quantized(box.x + dx),
                           root.quantized(box.y + dy))
    }

    function nudgeScale(factor) {
        const item = root.effectiveItem
        if (!root.canEdit(item) || !root.hasSize(item))
            return
        const box = root.boxOf(item)
        if (box === null || box.baseW <= 0 || box.baseH <= 0)
            return
        let scaleX = root.clampedScale(box.sx * factor)
        let scaleY = root.clampedScale(box.sy * factor)
        if (item.isGroup === true) {
            const uniform = root.clampedScale(Math.sqrt(box.sx * box.sy) * factor)
            scaleX = uniform
            scaleY = uniform
        }
        const w = box.baseW * scaleX
        const h = box.baseH * scaleY
        root.resizeCommitted(Number(item.id), root.quantized(box.cx - w / 2),
                             root.quantized(box.cy - h / 2), scaleX, scaleY)
    }

    function nudgeRotate(delta) {
        const item = root.effectiveItem
        if (!root.canRotate(item))
            return
        root.rotateCommitted(Number(item.id),
                             root.wrappedAngle(Number(item.rotation || 0) + delta))
    }

    // ------------------------------------------------------------ the surface
    activeFocusOnTab: root.editable && root.selectedItem !== null
    Accessible.role: Accessible.Graphic
    Accessible.ignored: root.selectedItem === null
    Accessible.name: {
        const item = root.effectiveItem
        if (item === null)
            return qsTr("Program canvas")
        const box = root.boxOf(item)
        const name = item.name !== undefined && item.name !== "" ? item.name
                                                                : qsTr("source")
        if (box === null || !box.hasSize)
            return qsTr("Selected source, %1, no picture yet, at %2, %3")
                .arg(name).arg(Math.round(box.x)).arg(Math.round(box.y))
        return qsTr("Selected source, %1, %2 by %3 pixels, at %4, %5")
            .arg(name).arg(Math.round(box.w)).arg(Math.round(box.h))
            .arg(Math.round(box.x)).arg(Math.round(box.y))
    }
    Accessible.description: {
        const item = root.effectiveItem
        if (item !== null && item.locked === true)
            return qsTr("Locked. Unlock it in the Sources panel to move, resize, rotate or crop it.")
        if (item !== null && item.isGroup === true)
            return qsTr("A group has no picture box on the canvas: drag it or use the arrow keys "
                        + "to move it. Its scale is on the Properties panel; it cannot be rotated "
                        + "or cropped here.")
        const remove = root.removable ? qsTr("Delete removes the placement from this canvas. ")
                                      : ""
        return qsTr("Arrow keys move by 1 pixel, Shift with an arrow by 10. "
                    + "Alt with Left or Right rotates by 1 degree, Shift Alt by 15. "
                    + "Plus and Minus scale. C toggles crop. Escape clears the selection. "
                    + "Drag the box to move, its edge and corner handles to resize, "
                    + "the handle above it to rotate. ") + remove
    }

    Keys.onPressed: function (event) {
        if (event.key === Qt.Key_Escape) {
            if (root.gesture !== "")
                root.endAt(false)
            root.selectionCleared()
            event.accepted = true
            return
        }
        if (root.gesture !== "")
            return
        const item = root.effectiveItem
        if (!root.canEdit(item))
            return
        if (root.removable
                && (event.key === Qt.Key_Delete || event.key === Qt.Key_Backspace)) {
            root.removeRequested(Number(item.id))
            event.accepted = true
            return
        }
        const shift = (event.modifiers & Qt.ShiftModifier) !== 0
        const alt = (event.modifiers & Qt.AltModifier) !== 0
        if (event.key === Qt.Key_C) {
            if (root.canCrop(item))
                root.cropModeRequested(!root.cropMode)
            event.accepted = true
            return
        }
        if (event.key === Qt.Key_Plus || event.key === Qt.Key_Equal) {
            root.nudgeScale(shift ? 1.1 : 1.01)
            event.accepted = true
            return
        }
        if (event.key === Qt.Key_Minus) {
            root.nudgeScale(shift ? 1 / 1.1 : 1 / 1.01)
            event.accepted = true
            return
        }
        if (event.key === Qt.Key_Left || event.key === Qt.Key_Right) {
            if (alt) {
                root.nudgeRotate((event.key === Qt.Key_Left ? -1 : 1)
                                 * (shift ? 15 : 1))
            } else {
                root.nudge((event.key === Qt.Key_Left ? -1 : 1) * (shift ? 10 : 1), 0)
            }
            event.accepted = true
            return
        }
        if (event.key === Qt.Key_Up || event.key === Qt.Key_Down) {
            root.nudge(0, (event.key === Qt.Key_Up ? -1 : 1) * (shift ? 10 : 1))
            event.accepted = true
        }
    }

    onSelectedIdChanged: {
        if (root.gesture !== "")
            root.endAt(false)
    }

    onCropModeChanged: {
        if (!root.cropMode && root.gesture === "crop")
            root.endAt(false)
    }

    // ---------------------------------------------------------------- drawing
    // Snap guides, 1 px in view space: the axes that snapped this move.
    Rectangle {
        visible: !isNaN(root.guideX)
        x: Math.round(root.originX + root.guideX * root.fit - width / 2)
        y: Math.round(root.originY)
        width: root.guidePx
        height: Math.round(root.canvasHeight * root.fit)
        color: Theme.accent2
        Accessible.ignored: true
    }

    Rectangle {
        visible: !isNaN(root.guideY)
        x: Math.round(root.originX)
        y: Math.round(root.originY + root.guideY * root.fit - height / 2)
        width: Math.round(root.canvasWidth * root.fit)
        height: root.guidePx
        color: Theme.accent2
        Accessible.ignored: true
    }

    // The selection, drawn rotated with the item. Handles are its children, so
    // they rotate with it and the crop/rotation gestures stay in one frame.
    Item {
        id: selection

        visible: root.effectiveItem !== null && root.shownBox !== null
        x: root.shownBox !== null ? root.originX + root.shownBox.x * root.fit : 0
        y: root.shownBox !== null ? root.originY + root.shownBox.y * root.fit : 0
        width: root.shownBox !== null ? Math.max(0, root.shownBox.w * root.fit) : 0
        height: root.shownBox !== null ? Math.max(0, root.shownBox.h * root.fit) : 0

        transform: Rotation {
            origin.x: selection.width / 2
            origin.y: selection.height / 2
            angle: root.shownBox !== null ? root.shownBox.rot : 0
        }

        Rectangle {
            anchors.fill: parent
            visible: root.shownBox !== null
                     && (root.shownBox.hasSize || root.shownBox.placeholder)
            color: root.cropActive
                   ? Qt.rgba(Theme.warn.r, Theme.warn.g, Theme.warn.b, 0.06)
                   : "transparent"
            border.width: root.handlesVisible ? Theme.focusWidth : Theme.borderWidth
            border.color: root.cropActive ? Theme.warn
                                          : (root.handlesVisible ? Theme.accent
                                                                 : Theme.muted)
            Accessible.ignored: true
        }

        // A size-less item with no placeholder box (the program canvas) is a
        // point until its source reports a size.
        Rectangle {
            anchors.centerIn: parent
            visible: root.shownBox !== null && !root.shownBox.hasSize
                     && !root.shownBox.placeholder
            width: Theme.scaled(8)
            height: Theme.scaled(8)
            radius: width / 2
            color: Theme.accent
            border.width: Theme.borderWidth
            border.color: Theme.text
            Accessible.ignored: true
        }

        // The remove affordance: a small x in the box header, inset from the
        // top-right corner so the top-right resize handle keeps its own target,
        // and checked before the handles in pressAt(). It is the rect
        // `removeHit()` tests, drawn rotated with the box.
        Rectangle {
            visible: root.removeVisible
            x: root.shownBox !== null
               ? Math.max(0, selection.width - root.removePx - root.removeInset) : 0
            y: root.removeInset
            width: root.removePx
            height: root.removePx
            radius: Theme.radiusXs
            color: Qt.rgba(Theme.scrim.r, Theme.scrim.g, Theme.scrim.b, 0.72)
            border.width: Theme.borderWidth
            border.color: Qt.rgba(Theme.text.r, Theme.text.g, Theme.text.b, 0.55)

            Text {
                anchors.centerIn: parent
                text: "\u00D7"
                color: Theme.text
                font.family: Theme.uiFont
                font.pixelSize: Theme.fontTable
                font.bold: true
                Accessible.ignored: true
            }
        }

        Text {
            visible: root.cropActive && root.shownBox !== null && root.shownBox.hasSize
            x: Theme.space1
            y: Theme.space1
            text: qsTr("crop")
            color: Theme.warn
            font.family: Theme.monoFont
            font.pixelSize: Theme.fontMicro
            Accessible.ignored: true
        }

        Repeater {
            model: ["tl", "t", "tr", "r", "br", "b", "bl", "l"]

            Rectangle {
                id: grip

                required property string modelData

                readonly property var fraction: root.handleFraction(modelData)

                visible: root.handlesVisible
                x: fraction[0] * selection.width - width / 2
                y: fraction[1] * selection.height - height / 2
                width: root.handlePx
                height: root.handlePx
                radius: Theme.radiusXs
                color: Theme.text
                border.width: Theme.borderWidth
                border.color: Theme.scrim
                // A group can move and scale but not rotate or crop; crop mode
                // turns the same eight grips into the crop edges.
                opacity: root.cropActive || root.canEdit(root.effectiveItem) ? 1 : 0.5
                Accessible.ignored: true
            }
        }

        // Rotation handle above the box, with the stem that explains it.
        Rectangle {
            visible: root.rotateVisible
            x: selection.width / 2 - width / 2
            y: Math.min(0, root.rotateOffsetView)
            width: Theme.borderWidth
            height: Math.max(1, Math.abs(root.rotateOffsetView) - root.handlePx / 2)
            color: Theme.accent
            Accessible.ignored: true
        }

        Rectangle {
            visible: root.rotateVisible
            x: selection.width / 2 - width / 2
            y: root.rotateOffsetView - height / 2
            width: Math.max(8, Theme.scaled(9))
            height: Math.max(8, Theme.scaled(9))
            radius: width / 2
            color: Theme.accent
            border.width: Theme.borderWidth
            border.color: Theme.text
            Accessible.ignored: true
        }
    }

    // One pointer surface over the whole picture: hit-testing is explicit so
    // the topmost item and the rotated handles are unambiguous.
    MouseArea {
        id: pointer

        anchors.fill: parent
        enabled: root.editable
        hoverEnabled: true
        acceptedButtons: Qt.LeftButton
        cursorShape: pointer.hoverX < 0 ? Qt.ArrowCursor
                                        : root.cursorAt(pointer.hoverX, pointer.hoverY)

        property real hoverX: -1
        property real hoverY: -1

        onPressed: function (mouse) {
            root.pressAt(mouse.x, mouse.y, mouse.modifiers)
        }

        onPositionChanged: function (mouse) {
            hoverX = mouse.x
            hoverY = mouse.y
            if (pressed)
                root.updateAt(mouse.x, mouse.y, mouse.modifiers)
        }

        onReleased: function (mouse) {
            root.updateAt(mouse.x, mouse.y, mouse.modifiers)
            root.endAt(true)
        }

        onCanceled: root.endAt(false)

        onExited: {
            hoverX = -1
            hoverY = -1
        }
    }

    function cursorAt(vx, vy) {
        if (!root.editable)
            return Qt.ArrowCursor
        if (root.removeHit(vx, vy))
            return Qt.PointingHandCursor
        const handle = root.handleAt(vx, vy)
        if (handle !== "")
            return handle === "rot" ? Qt.CrossCursor : root.handleCursor(handle)
        const p = root.toCanvas(vx, vy)
        const item = root.itemAt(p.x, p.y)
        if (item === null)
            return Qt.ArrowCursor
        return root.cropActive ? Qt.CrossCursor
                               : (root.canEdit(item) ? Qt.SizeAllCursor
                                                     : Qt.ArrowCursor)
    }

    // Rotate the eight resize cursors with the box, in 45 degree steps.
    function handleCursor(name) {
        const base = { tl: 45, t: 90, tr: 315, r: 0, br: 45, b: 90, bl: 315, l: 0 }
        const angle = base[name] + (root.shownBox !== null ? root.shownBox.rot : 0)
        const step = ((Math.round(angle / 45) % 4) + 4) % 4
        if (step === 0)
            return Qt.SizeHorCursor
        if (step === 1)
            return Qt.SizeFDiagCursor
        if (step === 2)
            return Qt.SizeVerCursor
        return Qt.SizeBDiagCursor
    }
}
