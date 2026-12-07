#pragma once

#include <QMutex>
#include <QPointer>
#include <QElapsedTimer>
#include <QQuickItem>
#include <QString>
#include <QTimer>
#include <QWindow>

#include <QtQml/qqmlregistration.h>

#include <atomic>

class VideoProducer;
class EngineBridge;
class EnginePreviewSource;
class TextureNode;
class QQuickWindow;
class QWindow;

// Shared redraw driver for the preview items. Each preview used to call `update()` and
// `window->update()` from its own 16 ms timer, so several items fired at different phases and the
// window presented two to four times per period (the 155-199 fps the operator saw) even though the
// engine runs at 60. Every preview item now only reports that it is live; one 16 ms tick dirties
// all of them and requests one frame per window, so a frame can only be presented once per period.
// The driver stops when no item has reported for 250 ms, so an idle window is not repainted.
//
// Reporting liveness is not the same as wanting a frame every 16 ms: the driver tick *is* the
// window-frame request, so an item that has nothing new to draw must pass the cadence its own ring
// publishes at, or the whole window composites 62.5 times a second for an unchanged picture
// (docs/wip/perf/AUDIT-PREVIEW.md C2). `intervalMs = 0` asks for every driver tick - that is what
// the local gradient needs, because it redraws one texture in place and its serial never moves.
// The driver keeps the pacing, so several panes still cost one window frame per tick.
// Both calls are GUI-thread only.
void requestPreviewFrame(QQuickItem *item, int intervalMs = 0);
void cancelPreviewFrame(QQuickItem *item);

// Cadence of the program ring, in fps: EngineBridge enables it with `max_fps = 0` ("every
// composited frame", i.e. the program rate) unless FERROUS_PREVIEW_RING_FPS overrides it, which is
// the lever a measurement run uses. The pane paints at the rate its ring publishes instead of at
// the driver's 16 ms tick, so the override has to be read the same way the ring config reads it.
int programRingFps();

// Minimum gap between two paint requests for a ring that publishes at `fps`, in ms. The 4 ms of
// slack is the projector's per-window cadence (projectorwindow.cpp): a 16 ms tick phase-locked to a
// 30 fps ring would ask just before each publish and draw the previous frame twice.
int previewRingGapMs(int fps);

// The rate a pane paints at: the rate its ring actually publishes, as measured from the engine's
// own publish sequence (EnginePreviewSource::fps() is the serial delta, so publishes the pane did
// not take still count and the number does not ratchet down when the pane polls slower than the
// ring), or `configuredFps` before the first measurement. A pane that asked at a fixed 60 on a
// 30 fps ring presented twice per published frame - the acceptance is paints <= 1.15 x the ring
// rate, so the cadence has to follow it.
int previewRingCadenceFps(double measuredFps, int configuredFps);

// The floor a preview pane keeps polling at while its ring is not delivering (no frame inside the
// liveness window, an acquire failure, a generation change, a GPU-reset recovery). ~4 Hz: the
// acquire loop is what re-opens a generation, so it must never stop, and a 1/16 duty cycle of
// redundant whole-window frames is cheaper than a pane that never recovers.
constexpr qint64 kPreviewIdleHeartbeatMs = 250;

// How long a prefetched shared-preview lease may stay unclosed before the GUI tick takes it over.
// A normal lease lives one painted frame (<= ~34 ms at 30 fps); 1 s can only mean the wrapper was
// abandoned (a hidden pane, a dock float, a minimised window) or the window stopped presenting.
// The tick then releases the CPU lease *and* raises the slot's free value: the release alone is not
// enough - the producer stages a GPU wait on every slot it cannot reuse, and a slot whose free
// value never arrives jams the frame the wait is attached to and every frame behind it (the
// GPU-reset verify wedge). See onTick for why that signal is safe.
constexpr qint64 kLeaseWatchdogMs = 1000;

// When the abandoned lease's frame was already gathered for a draw (the paint count moved since the
// acquire, or the lease was taken inside the sync), the render thread itself raises the fence from
// its own afterFrameEnd. This is how long the tick waits for that present, measured from the
// acquire (so one second after it first sees the lease stale), before raising it anyway: less would
// race a frame that is merely slow, more would leave a wedged queue parked. The signal is idempotent
// (the fence is monotonic), so a late tick signal after the node's own is harmless.
constexpr qint64 kLeaseSignalDeadlineMs = 2000;

// How long a preview item whose window went away keeps its 16 ms tick running before stopping it
// (AUDIT-PREVIEW C5). The render thread may already be inside a frame that was requested while the
// pane was on screen and can open one prefetched lease after the item saw it go; that lease can only
// be closed by this tick's watchdog. 2.5 s covers the lease deadlines above, then the item is fully
// idle (no tick, no frame requests) until the window's Expose transition restarts it.
constexpr qint64 kOffScreenTailMs = 2500;

// One open prefetched lease. The render thread opens it at afterFrameEnd and releases it when the
// frame that sampled it has been submitted; the GUI tick takes it over when no present closed it
// for kLeaseWatchdogMs (the wrapper was abandoned). Both go through claimPreviewLease, which takes
// the lease exactly once: the engine's release is generation-scoped - it decrements whatever lease
// the generation still holds - so a second release would free another consumer's lease (a projector
// on the same ring, or this pane's next prefetch). The fields change together under one mutex for
// the same reason: a release paired with another lease's fence is a release of the wrong lease.
//
// The record is also what lets the GUI side finish the release properly. It carries the slot's
// fence and the free value the *sampling* frame had to raise, plus the item's paint count at the
// acquire. `fenceHandle` is a borrowed NT handle: the engine owns it and the generation (which this
// lease keeps alive) owns the fence, so it is valid until the CPU lease is released.
struct PreviewLease
{
    mutable QMutex mutex;
    quint64 token = 0; // 0 = nothing open; otherwise the lease serial
    quint64 generation = 0;
    qint64 sinceMs = 0;
    quintptr fenceHandle = 0;
    quint64 freeValue = 0;
    quint32 consumerIndex = 0;
    qint64 adapterLuid = 0;
    // updatePaintNode count when the lease was opened, plus whether it was opened in afterFrameEnd.
    // Only a lease opened there - after the previous frame was submitted - is proven unsampled by a
    // paint count that has not moved: a lease opened inside the sync is sampled by the frame whose
    // sync it is, so that frame is in flight by definition (see onTick).
    quint32 paintsAtAcquire = 0;
    bool fromAfterFrameEnd = false;
};

// A claimed lease: what was open, for the side that has to close it.
struct PreviewLeaseClaim
{
    quint64 generation = 0;
    quint64 sinceMs = 0;
    quintptr fenceHandle = 0;
    quint64 freeValue = 0;
    quint32 consumerIndex = 0;
    qint64 adapterLuid = 0;
    quint32 paintsAtAcquire = 0;
    bool fromAfterFrameEnd = false;
    bool valid() const { return generation != 0; }
};

// Takes the open lease for release. Returns an empty claim when it is already taken (by the other
// side) or nothing is open. Callable from either thread.
PreviewLeaseClaim claimPreviewLease(PreviewLease *lease);

// Raises a shared-preview slot's free value from the GUI thread: the abandoned-lease watchdog's
// half of the C1/C2 release. `fenceHandle` is the NT handle the lease carried (the generation keeps
// it alive), and the signal must happen before the CPU lease is released or the producer stages a
// GPU wait on that slot that never completes.
//
// Exported so every ring consumer's watchdog uses the one implementation of the device discovery /
// OpenSharedFence / Signal / Flush dance (MultiviewTextureItem is the second caller) instead of a
// second copy of it. GUI thread only, same as the pane's tick.
bool signalPreviewFenceFree(quintptr fenceHandle, quint64 freeValue, qint64 adapterLuid,
                            QString *error);

// QQuickItem that draws a D3D11 shared texture produced outside Qt as a normal
// scene-graph node. Because it is ordinary QSG content, QML popups, overlays
// and other items can render above it.
//
// Ported from qt-texture-spike/textureitem.*.
class TextureItem : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QObject *producer READ producer WRITE setProducer NOTIFY producerChanged)
    Q_PROPERTY(QObject *engineProducer READ engineProducer WRITE setEngineProducer
                   NOTIFY engineProducerChanged)
    Q_PROPERTY(QString mappingText READ mappingText NOTIFY mappingTextChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)

public:
    explicit TextureItem(QQuickItem *parent = nullptr);
    ~TextureItem() override;

    QObject *producer() const;
    void setProducer(QObject *producer);

    QObject *engineProducer() const;
    void setEngineProducer(QObject *engineProducer);

    QString mappingText() const { return m_mappingText; }
    bool hasFrame() const { return m_hasFrame; }

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~TextureNode on the render thread.
    void onNodeDestroyed(TextureNode *node);

    // The open prefetched lease a TextureNode claims before it releases the CPU lease (see
    // claimPreviewLease). Exactly one side releases it: the node on the render thread, or the
    // tick's watchdog on the GUI thread.
    PreviewLease *leaseGate() { return &m_lease; }

    // updatePaintNode calls so far. Read by the node when it opens a lease; the tick compares it
    // against the acquire to know whether a draw can reference the bound texture (see onTick).
    quint32 paintCount() const { return m_paintCount.load(std::memory_order_relaxed); }

signals:
    void producerChanged();
    void engineProducerChanged();
    void mappingTextChanged();
    void hasFrameChanged();

protected:
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;
    // The window's Expose transition is the only "on screen again" signal; visibilityChanged does
    // not fire when a window is covered/uncovered by DWM or another desktop.
    bool eventFilter(QObject *watched, QEvent *event) override;

private slots:
    void onTick();
    void updateMappingText();

private:
    void ensureRequestedSize(bool force);
    void setHasFrame(bool hasFrame);
    void reportCadence(qint64 now);
    // Start/stop the 16 ms tick and the frame requests from the item's own state: producers, pane
    // visibility and the window's exposure (AUDIT-PREVIEW C5). A lease the watchdog still has to
    // close keeps the tick alive even when nothing is on screen.
    void syncActivity();
    void noteSurfaceExposure(bool exposed);
    // Stops the 16 ms tick once the off-screen tail is over and nothing is outstanding, and says so
    // once (the transition line already reported the exposure; this is the "pane is now idle" row).
    void stopOffScreenTick();

    QPointer<QObject> m_producerObject;
    VideoProducer *m_producer = nullptr;
    EnginePreviewSource *m_engineSource = nullptr;
    // The bridge whose exposure signal this item follows (the engine producer's). The item's own
    // window is not enough for the DWM-cloaked case: Qt reports that window as exposed, so the
    // shell signal is what stops the tick there.
    EngineBridge *m_exposureBridge = nullptr;

    QTimer m_tick;
    // Paint cadence (see onTick): when the item last counted an ask. The driver paces the window
    // frames from the interval the tick reports.
    qint64 m_lastAskMs = 0;
    // Diagnostic only: the interval the last tick computed and the pieces it was derived from, so
    // the 1 Hz cadence line can show why a pane is on its heartbeat instead of the ring rate.
    int m_lastIntervalMs = -1;
    int m_lastCadenceFps = 0;
    bool m_lastDelivering = false;
    // The pane is on screen and wants a prefetched frame: set by the tick while visible, cleared
    // when it is hidden/minimised or loses its producers. The prefetch at afterFrameEnd is gated on
    // it, so a hidden pane never keeps the ring held.
    std::atomic<bool> m_wantFrame{false};
    // Whether the picture the last paint left on screen is a ring frame. Only then can the cadence
    // gate the requests: the local gradient redraws ONE texture in place under its keyed mutex, so
    // its frameSerial() does not move per frame and pacing it would freeze the fallback.
    std::atomic<bool> m_enginePainted{false};
    // The open lease (opened and claimed by the node; the tick's watchdog claims it on the GUI
    // thread when no present closed it).
    PreviewLease m_lease;
    // When this item last saw itself off screen (hidden/minimised/not exposed). The tick keeps
    // running until the bounded tail (kOffScreenTailMs) has passed with nothing outstanding, so an
    // in-flight prefetch can still be closed; then it stops. 0 = on screen.
    qint64 m_offScreenSinceMs = 0;
    // A generation whose CPU lease the tick had to take over but could not hand to the engine
    // inside its mutex deadline. Retried every tick; the fence was already raised, so only the
    // engine's lease count is outstanding. GUI thread only.
    quint64 m_releasePending = 0;
    // Render-thread reporting for the tick's cadence gate and self-check.
    std::atomic<quint32> m_paintCount{0};
    // Self-check (C2): asks/paints per second, the ring serial the last line saw, and the
    // rate-limit clocks for the stall / orphaned-lease warnings.
    quint32 m_asksSinceLog = 0;
    quint32 m_asksAtLog = 0;
    quint32 m_paintsAtLog = 0;
    quint64 m_serialAtLog = 0;
    quint64 m_serialSeen = 0;
    qint64 m_serialSeenMs = 0;
    qint64 m_cadenceLogMs = 0;
    qint64 m_lastStallWarnMs = 0;
    qint64 m_lastLeaseWarnMs = 0;
    QSize m_lastRequested;
    QString m_mappingText;
    QElapsedTimer m_mappingClock;
    bool m_hasFrame = false;
    // The window whose Expose events this item watches, and the last exposure it saw (the transition
    // is the only evidence line; nothing here polls).
    QPointer<QWindow> m_filteredWindow;
    bool m_lastSurfaceExposed = true;
    std::atomic<bool> m_connectedRenderSignals{false};

    // Render-thread-only state.
    TextureNode *m_node = nullptr;
    // Set by the sync, read by afterFrameEnd of the same frame: only a present that resynced this
    // item is known to have carried its picture, so only that one closes the prefetched lease.
    bool m_framePainted = false;
    // The sync already asked the ring for this frame and was refused: afterFrameEnd must not ask
    // again (two acquires per painted frame while a ring is stalled).
    bool m_acquireAttempted = false;
};
