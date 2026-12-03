import QtQuick

// Static Studio Glass backdrop: bg + the three radial blobs from theme.rs:97-101.
//
// Copied from qt-theme-spike/GlassBackdrop.qml. The Canvas paints only on
// theme/size changes and keeps the result in a texture, so there is no
// per-frame GPU work while idle. The flat shells hide this item entirely.
Canvas {
    id: canvas

    visible: Theme.glassy
    renderStrategy: Canvas.Immediate
    layer.enabled: true
    layer.smooth: true

    onWidthChanged: requestPaint()
    onHeightChanged: requestPaint()
    onVisibleChanged: if (visible) requestPaint()

    Connections {
        target: Theme
        function onStyleChanged() { canvas.requestPaint() }
        function onGlassLevelChanged() { canvas.requestPaint() }
        function onHighContrastChanged() { canvas.requestPaint() }
    }

    function css(c, a) {
        return "rgba(" + Math.round(c.r * 255) + ","
                       + Math.round(c.g * 255) + ","
                       + Math.round(c.b * 255) + ","
                       + Math.max(0, Math.min(1, a)) + ")"
    }

    onPaint: {
        const ctx = getContext("2d")
        ctx.reset()

        const w = width
        const h = height
        if (w <= 0 || h <= 0)
            return

        ctx.fillStyle = css(Theme.bg, 1)
        ctx.fillRect(0, 0, w, h)

        if (!Theme.glassy)
            return

        const scale = Math.max(w, h)
        const strength = Theme.glassStrength
        const blobs = Theme.blobs

        for (let i = 0; i < blobs.length; ++i) {
            const b = blobs[i]
            const cx = b.x * w
            const cy = b.y * h
            const r = b.radius * scale
            const a = (b.alpha / 255) * strength

            const g = ctx.createRadialGradient(cx, cy, 0, cx, cy, r)
            // theme.rs:536 — rings at 0.35 (a*0.55), 0.68 (a*0.20), 1.0 (0).
            g.addColorStop(0.0, css(b.color, a))
            g.addColorStop(0.35, css(b.color, a * 0.55))
            g.addColorStop(0.68, css(b.color, a * 0.20))
            g.addColorStop(1.0, css(b.color, 0))

            ctx.fillStyle = g
            ctx.fillRect(cx - r, cy - r, r * 2, r * 2)
        }
    }
}
