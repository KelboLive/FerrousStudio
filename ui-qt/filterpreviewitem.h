#pragma once

#include <QElapsedTimer>
#include <QMutex>
#include <QQuickItem>
#include <QSize>
#include <QString>
#include <QTimer>

#include <atomic>

#include "textureitem.h"

class EngineBridge;
class FilterPreviewNode;
class QSGNode;
class QQuickWindow;
struct FerrousSharedPreview;

// The filters pane's A/B picture (docs/wip/ui-parity/FILTERS-AB.md §5 step 6): the engine's
// "preview" shared-ring target drawn as one quad, letterboxed into the pane's frame.
//
// Protocol (the multiview grid's shape - docs/wip/perf/MULTIVIEW-DESIGN.md §4.1 - which is the
// pane's C1/C2 discipline without the prefetch):
//   * ONE lease per painted frame, taken in the scene-graph sync (`updatePaintNode`), waited on
//     with the GPU-side `ID3D11DeviceContext4::Wait` in `beforeRendering` (render thread, never the
//     GUI), signalled with the frame's free_value and released from `afterFrameEnd`, after the frame
//     that sampled it was submitted. The lease never spans a frame boundary, so the target needs
//     ONE consumer (`EngineBridge::kFilterPreviewConsumers`) - not the Preview dock's two, whose
//     second fence exists because its prefetched lease outlives the frame.
//   * The lease is recorded in a `PreviewLease` gate so the GUI tick can close a lease whose
//     present never came (a hidden dock, a minimised window, a stopped render thread). That path
//     signals the slot free *before* it releases: releasing without the free value leaves the
//     producer staging a GPU wait on that slot forever.
//   * Release before abandon: a node that is dropped (a dock float into another window, a scene
//     graph reset, destruction) closes the open lease first - the engine refuses every later
//     acquire of a generation while one of its leases is held.
//
// Gating: the item asks for the "preview" ring only while it is effectively visible (the panel
// binds its `visible` to "comparison live && dock on screen"), the window is not minimised/hidden
// and the engine is up. Every other state withdraws the owner bit
// (`EngineBridge::previewSharedDisableFilterPreview`) and stops the 16 ms tick; the tick stays alive
// only until the watchdog has closed an outstanding lease. There is no timer while the pane is off.
//
// A ring generation change from the bridge (`expectedGeneration`, which the panel feeds from
// `FiltersBridge::filterPreviewRingGeneration`) clears the painted picture and re-opens the ring:
// the pane must never stretch a previous canvas-size picture into a new generation's pane.
//
// Not a QML type: the panel gets one instance from
// `EngineBridge::createFilterPreviewItem(abFrame)` (the multiview grid's rule: no new QML module
// type for one dock). It reads `hasFrame` / `active` / `stateText` / `frameSize` /
// `ringGeneration` and is driven by its visibility and `expectedGeneration`.
class FilterPreviewItem : public QQuickItem
{
    Q_OBJECT

    // Whether the item is currently asking for the ring (visible, engine up, owner bit set).
    Q_PROPERTY(bool active READ active NOTIFY activeChanged)
    // A ring frame is on screen and fresh (the last acquire is under 1.5 s old, or 5 s while the
    // engine reports a GPU rebuild). Never set on a promise.
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)
    // One line for diagnostics/evidence: "live", "waiting for the preview ring", "pane hidden",
    // "adapter mismatch", "device error", "preview ring unavailable (…)".
    Q_PROPERTY(QString stateText READ stateText NOTIFY stateTextChanged)
    // The ring picture's size in pixels (0x0 before the first frame): the pane can print it and the
    // letterbox is computed from it.
    Q_PROPERTY(QSize frameSize READ frameSize NOTIFY frameSizeChanged)
    // The ring generation the last painted picture belongs to (0 before the first frame).
    Q_PROPERTY(qulonglong ringGeneration READ ringGeneration NOTIFY ringGenerationChanged)
    // The generation the bridge last reported for the target (`filterPreviewRingGeneration`). When
    // it differs from the painted one the picture is cleared and re-opened instead of stretched.
    Q_PROPERTY(qulonglong expectedGeneration READ expectedGeneration WRITE setExpectedGeneration
                   NOTIFY expectedGenerationChanged)

public:
    explicit FilterPreviewItem(EngineBridge *bridge, QQuickItem *parent = nullptr);
    ~FilterPreviewItem() override;

    bool active() const { return m_active.load(std::memory_order_relaxed); }
    bool hasFrame() const { return m_hasFrame; }
    QString stateText() const { return m_stateText; }
    QSize frameSize() const { return m_frameSize; }
    qulonglong ringGeneration() const { return m_ringGeneration.load(std::memory_order_relaxed); }
    qulonglong expectedGeneration() const
    {
        return m_expectedGeneration.load(std::memory_order_relaxed);
    }
    void setExpectedGeneration(qulonglong generation);

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~FilterPreviewNode on the render thread.
    void onNodeDestroyed(FilterPreviewNode *node);

    // Render-thread reporting (atomics and qWarning only).
    void noteDeviceError(int hresult);

    // The open lease the node claims before it releases (textureitem.h `claimPreviewLease`).
    // Exactly one side releases it: the node on the render thread, or the tick's watchdog.
    PreviewLease *leaseGate() { return &m_lease; }
    // updatePaintNode calls so far (diagnostics, and the tick's self-check).
    quint32 paintCount() const { return m_paintCount.load(std::memory_order_relaxed); }

signals:
    void activeChanged();
    void hasFrameChanged();
    void stateTextChanged();
    void frameSizeChanged();
    void ringGenerationChanged();
    void expectedGenerationChanged();

protected:
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;

private slots:
    void onTick();

private:
    void refreshActivity();
    void setActive(bool active);
    void ensureRing(qint64 now);
    void setHasFrame(bool hasFrame);
    void setStateText(const QString &text);
    void setFrameSize(const QSize &size);
    void reportCadence(qint64 now);
    void noteAcquireFailure(qint32 code);
    void noteLuidMismatch(qint64 engineLuid, qint64 qtLuid);
    void noteFrame(const FerrousSharedPreview &preview);
    bool shouldBeActive() const;
    void scheduleActivityCheck();

    EngineBridge *m_bridge = nullptr;
    QTimer m_tick;

    // GUI thread request state.
    std::atomic<bool> m_active{false};
    bool m_ringEnabled = false;
    quint32 m_ringConsumers = 0;
    qint32 m_ringCode = 0;
    int m_reenableAttempts = 0;
    qint64 m_lastReenableMs = 0;
    qint64 m_enableAtMs = 0;
    // Fed by the bridge: the ring generation the pane expects (see the class comment). Atomic
    // because the scene-graph sync reads it.
    std::atomic<qulonglong> m_expectedGeneration{0};
    // Asks the next sync to drop the painted picture (consumed on the render thread).
    std::atomic<bool> m_clearPicture{false};

    // Lease bookkeeping (opened by the node, closed by the node or the watchdog).
    PreviewLease m_lease;
    quint64 m_releasePending = 0;

    // Render-thread reporting, atomics only (the GUI tick reads them).
    std::atomic<quint32> m_paintCount{0};
    std::atomic<quint64> m_serial{0};
    std::atomic<quint64> m_ringGeneration{0};
    std::atomic<quint32> m_frameWidth{0};
    std::atomic<quint32> m_frameHeight{0};
    std::atomic<qint64> m_lastFrameMs{0};
    std::atomic<int> m_acquireCode{0};
    std::atomic<bool> m_luidMismatch{false};
    std::atomic<int> m_deviceError{0};

    bool m_hasFrame = false;
    QSize m_frameSize;
    // The generation whose `ringGenerationChanged` the tick last emitted (GUI thread).
    quint64 m_reportedGeneration = 0;
    QString m_stateText;

    // 1 Hz cadence line under FERROUS_PERF_LOG, and the stall canary.
    quint32 m_asksSinceLog = 0;
    quint32 m_paintsAtLog = 0;
    quint64 m_serialAtLog = 0;
    qint64 m_cadenceLogMs = 0;
    qint64 m_lastStallWarnMs = 0;
    qint64 m_lastLeaseWarnMs = 0;
    quint64 m_loggedGeneration = 0;
    // The ring rate measured from the acquire serial deltas: the pane paints at the rate the ring
    // publishes, not at the driver's 16 ms tick.
    double m_measuredFps = 0.0;
    quint64 m_fpsSerial = 0;
    QElapsedTimer m_fpsClock;

    // Render-thread-only state.
    FilterPreviewNode *m_node = nullptr;
    // This frame's sync reached the picture (afterFrameEnd closes the lease only then).
    bool m_framePainted = false;
    // When this pane last took a lease (the ring cadence gate; reset whenever it goes idle).
    qint64 m_gateMs = 0;
    std::atomic<bool> m_connectedRenderSignals{false};
};
