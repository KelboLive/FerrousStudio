#pragma once

#include <QElapsedTimer>
#include <QMutex>
#include <QPointer>
#include <QRectF>
#include <QQuickItem>
#include <QString>
#include <QTimer>
#include <QVariantList>
#include <QVector>
#include <QWindow>

#include <atomic>

#include "textureitem.h"

class EngineBridge;
class MultiviewTextureNode;
class QSGNode;
class QQuickWindow;
struct FerrousSharedPreview;

// One tile's placement in the grid's own coordinate space (the geometry's sheet: `destX/destY` +
// `destWidth/destHeight` are already the clipped picture rect for both `contain` and `cover`) and
// the source crop in normalized texture coordinates. Plain numbers only: the render thread reads
// this list, never a QVariant, so a QML edit can land while a frame is in flight.
struct MultiviewTileDraw
{
    QRectF dest;
    QRectF uv; // (u0, v0, width = u1-u0, height = v1-v0)
};

// T0 of the live multiview grid (docs/wip/perf/MULTIVIEW-DESIGN.md §4.1): the dock draws the
// programme picture itself, straight from the shared D3D12 ring the compositor is already
// publishing, one quad per geometry tile. No engine compose, no copy, no read-back; the tiles are
// the *same* picture, which is what T0 honestly is (the design's §0 table says so and the panel
// labels it "programme", not per-scene).
//
// Tier (b) (§4.3) is the same item with one difference: the ring it leases is the grid's **tile
// sheet** — one picture composed per tile, at tile size, laid out as the grid's cells — instead of
// the programme canvas. Every tile then samples its own cell (`cell = index % columns`,
// `index / columns`) with the geometry's `uv` remapped into it, and the dest_rect is unchanged
// (one placement source, exactly as T0). The sheet is not a canvas target: it is a ring at
// `columns * tile_w` by `rows * tile_h`, so the programme compose is untouched (§4.3, and
// `Engine::set_multiview_grid`'s doc). The property `tileSheet` selects it; when the bridge cannot
// serve a sheet (an engine without the export, a CPU compositor, a LUID mismatch) the item falls
// back to T0's programme ring and says so in `stateText` — never a placeholder over a live tile.
//
// Protocol (the projector item's, plus the pane's C1/C2 release discipline):
//   * ONE lease for the whole dock, taken in the scene-graph sync (`updatePaintNode`), waited on
//     with the GPU-side ID3D11DeviceContext4::Wait in `beforeRendering` (never on the GUI thread),
//     signalled with the frame's free_value and released from `afterFrameEnd`, after the frame that
//     sampled it was submitted. The lease never spans a frame boundary, which is why the ring needs
//     one consumer for this dock, not two (EngineBridge::kMultiviewConsumers).
//   * The lease is also recorded in a PreviewLease gate, so the GUI tick can close a lease whose
//     present never came (a hidden dock, a minimised window, a stopped render thread). That path
//     signals the slot free before it releases, exactly like the pane's watchdog: releasing
//     without the free value leaves the producer waiting on a slot forever.
//   * Release before abandon: dropping the QSG node (a dock float into another window, a scene
//     graph reset, destruction) closes the open lease first - the old wrapper may never present
//     again, and the engine refuses every later acquire of a generation while a lease is held.
//
// Gating: the item asks for the ring only while it has tiles, is effectively visible (closed dock,
// another tab, a minimised or hidden window all mean "not visible") and the engine is up. Every
// other state withdraws the owner bit and stops the tick; the tick only stays alive while a lease
// or a deferred release is still outstanding (the watchdog's bounded tail). There is no timer
// running while the dock is closed.
//
// Not a QML type: the panel gets one instance from
// `EngineBridge::createMultiviewGridItem(previewCanvas)` (docs §5.1: no new QML module type for one
// dock), drives `tiles` / `sheetWidth` / `sheetHeight` and reads `hasFrame` / `stateText`.
class MultiviewTextureItem : public QQuickItem
{
    Q_OBJECT

    // The geometry rows the panel already draws (ferrous_multiview_geometry_json, flattened by
    // MultiviewBridge): only `destX/destY/destWidth/destHeight` and `u0..v1` are used. Those are
    // exactly the `dest_rect`/`uv` of `ferrous_multiview_sheet_json` for the same config and size
    // (crates/ferrous-multiview/src/sheet.rs re-projects the geometry; its tests pin the
    // equality), so the grid has one placement source, not a second one.
    Q_PROPERTY(QVariantList tiles READ tiles WRITE setTiles NOTIFY tilesChanged)
    // The coordinate space of `tiles` (the geometry's canvas size). The node scales the rects by
    // item size / sheet size, so a stale sheet between a resize and the bridge's recompute is a
    // one-frame scale, not a misplaced tile.
    Q_PROPERTY(int sheetWidth READ sheetWidth WRITE setSheetWidth NOTIFY sheetSizeChanged)
    Q_PROPERTY(int sheetHeight READ sheetHeight WRITE setSheetHeight NOTIFY sheetSizeChanged)
    // A ring frame is on screen and fresh (the last acquire is under 1.5 s old, or 5 s while the
    // engine reports a GPU rebuild). The panel's chip and its schematic fallback read this; it is
    // never set on a promise.
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)
    // One line for the chip: "live program ring", "waiting for the program ring", "adapter
    // mismatch", "no tiles", "engine not running", "dock hidden", "program ring unavailable (…)".
    Q_PROPERTY(QString stateText READ stateText NOTIFY stateTextChanged)
    // Multiview tier (b): draw the per-tile pictures instead of the programme canvas. When the
    // bridge cannot serve a sheet the item stays on T0 (the programme ring) and `stateText` says
    // "programme (no tile sheet)" — the panel must not label those tiles as per-scene pictures.
    Q_PROPERTY(bool tileSheet READ tileSheet WRITE setTileSheet NOTIFY tileSheetChanged)
    // The grid the sheet is laid out with, in cells. A tile samples cell `index % columns`,
    // `index / columns`, the same arithmetic `tile_cell` uses in the engine. `0` = unknown: the
    // item then treats every tile as the whole texture (T0's uv), which is only correct for a
    // one-tile grid.
    Q_PROPERTY(int tileColumns READ tileColumns WRITE setTileColumns NOTIFY tileGridChanged)
    Q_PROPERTY(int tileRows READ tileRows WRITE setTileRows NOTIFY tileGridChanged)

public:
    explicit MultiviewTextureItem(EngineBridge *bridge, QQuickItem *parent = nullptr);
    ~MultiviewTextureItem() override;

    QVariantList tiles() const { return m_tiles; }
    void setTiles(const QVariantList &tiles);

    int sheetWidth() const { return m_sheetWidth; }
    void setSheetWidth(int width);
    int sheetHeight() const { return m_sheetHeight; }
    void setSheetHeight(int height);

    bool hasFrame() const { return m_hasFrame; }
    QString stateText() const { return m_stateText; }

    bool tileSheet() const { return m_tileSheet; }
    void setTileSheet(bool on);
    int tileColumns() const { return m_tileColumns; }
    void setTileColumns(int columns);
    int tileRows() const { return m_tileRows; }
    void setTileRows(int rows);

    // Whether the last lease actually came from the tile sheet (tier (b)) rather than the
    // programme ring (T0). Read by the panel's chip through `stateText`.
    bool tileSheetLive() const { return m_tileSheetLive.load(std::memory_order_relaxed); }

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~MultiviewTextureNode on the render thread.
    void onNodeDestroyed(MultiviewTextureNode *node);

    // Render-thread reporting (atomics and qWarning only, like the pane's EnginePreviewSource).
    void noteDeviceError(int hresult);

    // The open lease the node claims before it releases (textureitem.h `claimPreviewLease`).
    // Exactly one side releases it: the node on the render thread, or the tick's watchdog.
    PreviewLease *leaseGate() { return &m_lease; }
    // updatePaintNode calls so far (diagnostics, and the tick's self-check).
    quint32 paintCount() const { return m_paintCount.load(std::memory_order_relaxed); }
    // Whether the grid is currently asking for the ring. Read by the render thread, so atomic.
    bool active() const { return m_active.load(std::memory_order_relaxed); }

signals:
    void tilesChanged();
    void sheetSizeChanged();
    void hasFrameChanged();
    void stateTextChanged();
    void tileSheetChanged();
    void tileGridChanged();

protected:
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;
    // A dock float reparents the grid into its own QQuickWindow; exposure transitions arrive there
    // and are the only "on screen again" signal (visibilityChanged does not fire for them).
    bool eventFilter(QObject *watched, QEvent *event) override;

private slots:
    void onTick();

private:
    void refreshActivity();
    void setActive(bool active);
    void ensureRing(qint64 now);
    void ensureSheet(qint64 now);
    void rebuildDraws();
    // The one acquire the sync takes: the tile sheet (tier (b)) when it is wanted and the bridge
    // can serve it, else T0's programme ring. Fills `out` and returns the ABI code.
    qint32 acquireFrame(FerrousSharedPreview *out);
    // Tier (b): ask the bridge for the grid's sheet. Returns false when the bridge has no sheet
    // surface at all (the caller then keeps T0).
    bool bridgeHasTileSheet() const;
    void setHasFrame(bool hasFrame);
    void setStateText(const QString &text);
    void reportCadence(qint64 now, const char *dockState);
    void noteAcquireFailure(qint32 code);
    void noteLuidMismatch(qint64 engineLuid, qint64 qtLuid);
    void noteFrame(const FerrousSharedPreview &preview);
    bool shouldBeActive() const;
    void scheduleActivityCheck();

    EngineBridge *m_bridge = nullptr;
    QTimer m_tick;

    QVariantList m_tiles;
    QVector<MultiviewTileDraw> m_draws;
    mutable QMutex m_drawMutex;
    int m_sheetWidth = 0;
    int m_sheetHeight = 0;

    // Tier (b): the tile sheet.
    bool m_tileSheet = false;
    int m_tileColumns = 0;
    int m_tileRows = 0;
    // Whether the sheet ring has been requested (one owner bit for the grid, like the programme
    // ring's; the sheet is its own ring, so it is a separate request).
    bool m_sheetEnabled = false;
    qint32 m_sheetCode = 0;
    std::atomic<bool> m_tileSheetLive{false};

    // GUI thread request state.
    std::atomic<bool> m_active{false};
    QPointer<QWindow> m_filteredWindow;
    bool m_ringEnabled = false;
    quint32 m_ringConsumers = 0;
    qint32 m_ringCode = 0;
    bool m_enableFallbackAllowed = true;
    int m_reenableAttempts = 0;
    qint64 m_lastReenableMs = 0;
    qint64 m_enableAtMs = 0;

    // Lease bookkeeping (opened by the node, closed by the node or the watchdog).
    PreviewLease m_lease;
    quint64 m_releasePending = 0;

    // Render-thread reporting, atomics only (the GUI tick reads them).
    std::atomic<quint32> m_paintCount{0};
    std::atomic<quint64> m_serial{0};
    std::atomic<quint64> m_generation{0};
    std::atomic<qint64> m_lastFrameMs{0};
    std::atomic<int> m_acquireCode{0};
    std::atomic<bool> m_luidMismatch{false};
    std::atomic<int> m_deviceError{0};

    bool m_hasFrame = false;
    QString m_stateText;

    // Cadence self-check (1 Hz, under FERROUS_PERF_LOG) and the stall canary. The counters are the
    // item's own; nothing new polls while the dock is closed.
    quint32 m_asksSinceLog = 0;
    quint32 m_asksAtLog = 0;
    quint32 m_paintsAtLog = 0;
    quint64 m_serialAtLog = 0;
    qint64 m_cadenceLogMs = 0;
    qint64 m_lastStallWarnMs = 0;
    qint64 m_lastLeaseWarnMs = 0;
    quint64 m_loggedGeneration = 0;
    // Measured ring rate from the acquire serial deltas (the pane's rule: paint at the rate the
    // ring actually publishes, not at the driver's 16 ms tick).
    double m_measuredFps = 0.0;
    quint64 m_fpsSerial = 0;
    QElapsedTimer m_fpsClock;

    // Render-thread-only state.
    MultiviewTextureNode *m_node = nullptr;
    // This frame's sync reached the picture (afterFrameEnd closes the lease only then).
    bool m_framePainted = false;
    // When this dock last took a lease (the ring cadence gate; reset whenever it goes idle).
    qint64 m_gateMs = 0;
    std::atomic<bool> m_connectedRenderSignals{false};
};
