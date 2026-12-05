#pragma once

#include <QElapsedTimer>
#include <QPointer>
#include <QQuickItem>
#include <QString>
#include <QTimer>

#include <QtQml/qqmlregistration.h>

#include <atomic>
#include <cstdint>

class EngineBridge;
class QQuickWindow;
class QSGNode;
class VerticalTextureNode;

struct FerrousSharedPreview;

// The Vertical dock's live picture.
//
// This is the thin sibling of EnginePreviewSource: the same shared D3D12 ring
// protocol (BGRA8 texture + a shared fence per slot, no CPU read-back), but it
// asks the engine for the "vertical" target instead of "program". The engine
// composes the vertical canvas once; this target only publishes that picture,
// so the dock draws the already-composed vertical frame (no second render of
// the scene, docs/PLAN-STUDIO-RENDER.md §4.3).
//
// The controller is the GUI-thread half: it probes support, enables the target
// only while the dock is on screen, notices stalls and publishes state to QML.
// VerticalTextureItem (below) is the scene-graph half: it acquires a slot,
// waits for the shared fence before Qt samples it, signals free_value after the
// frame is submitted and releases the generation.
//
// Fallback: when the target is unsupported (an engine that predates it), the
// dock keeps drawing its schematic boxes and safe-area bands; `reasonText`
// says why. The schematic is never the default on a capable engine.
class VerticalPreviewController : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY enabledChanged)
    // Whether the Vertical dock is on screen. Like the Preview dock's
    // `paneVisible`: a requested ring keeps the vertical canvas composing, so it
    // may only be requested while something draws it (docs/GPU-BUDGET.md).
    Q_PROPERTY(bool paneVisible READ paneVisible WRITE setPaneVisible NOTIFY paneVisibleChanged)
    Q_PROPERTY(bool supported READ supported NOTIFY statsChanged)
    Q_PROPERTY(bool live READ live NOTIFY statsChanged)
    Q_PROPERTY(bool active READ live NOTIFY statsChanged)
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(int width READ width NOTIFY statsChanged)
    Q_PROPERTY(int height READ height NOTIFY statsChanged)
    Q_PROPERTY(quint64 generation READ generation NOTIFY statsChanged)
    Q_PROPERTY(quint64 frames READ frames NOTIFY statsChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statsChanged)
    Q_PROPERTY(QString liveText READ liveText NOTIFY statsChanged)
    Q_PROPERTY(QString reasonText READ reasonText NOTIFY statsChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY statsChanged)

public:
    explicit VerticalPreviewController(EngineBridge *bridge, QObject *parent = nullptr);

    EngineBridge *bridge() const { return m_bridge; }

    bool enabled() const { return m_enabled; }
    bool paneVisible() const { return m_paneVisible; }
    bool supported() const { return m_supported; }
    bool unsupported() const { return m_unsupported; }
    bool live() const;
    bool enginePath() const { return live(); }
    double fps() const { return m_fps; }
    int width() const { return m_width.load(std::memory_order_relaxed); }
    int height() const { return m_height.load(std::memory_order_relaxed); }
    quint64 generation() const { return m_generation.load(std::memory_order_relaxed); }
    quint64 frames() const { return m_frames.load(std::memory_order_relaxed); }
    quint64 serial() const { return m_serial.load(std::memory_order_relaxed); }
    QString statusText() const { return m_statusText; }
    QString liveText() const { return m_liveText; }
    QString reasonText() const { return m_reasonText; }
    QString detail() const { return m_detail; }

    void setEnabled(bool enabled);
    void setPaneVisible(bool visible);

    // ---- render thread (VerticalTextureItem) ------------------------------
    // True while the dock wants frames. Answered from an atomic: the render
    // thread never reads a QObject property.
    bool demandSignal() const { return m_demand.load(std::memory_order_relaxed); }
    // True while a live frame may be drawn (published by the GUI-thread poll, so
    // the render thread never races on plain bools).
    bool showing() const { return m_showing.load(std::memory_order_relaxed); }
    // ferrous_preview_shared_acquire_target(handle, "vertical", out).
    qint32 acquire(FerrousSharedPreview *out);
    // ferrous_preview_shared_release(handle, generation); generations are
    // process-unique, so this call is target-agnostic.
    void release(quint64 generation);
    // Reporting only touches atomics (no QObject state cross-thread).
    void noteFrame(quint64 serial, int width, int height, quint32 slot, quint64 generation);
    void noteAcquireFailure(int code);
    void noteLuidMismatch(qint64 engineLuid, qint64 qtLuid);
    void noteDeviceError(int hresult);

signals:
    void enabledChanged();
    void paneVisibleChanged();
    void statsChanged();

private slots:
    void poll();

private:
    void requestTarget();
    void withdrawTarget();
    void updatePublishState();
    bool verticalCanvasOff();
    static qint64 nowMs();

    EngineBridge *m_bridge = nullptr;
    QTimer m_pollTimer;

    bool m_enabled = true;
    // False until Main.qml's `paneVisible` binding settles: the vertical dock is
    // a tab, so requesting its ring at startup would compose a canvas nobody
    // sees.
    bool m_paneVisible = false;
    bool m_supported = false;
    bool m_unsupported = false;
    bool m_requested = false;
    bool m_probeDeferred = false;
    quint64 m_engineEpoch = 0;
    quint64 m_gpuEpoch = 0;
    qint64 m_requestedAtMs = 0;
    qint64 m_lastReenableMs = 0;
    // The vertical canvas is a Settings > Video field; without it the ring is accepted but can
    // never publish. Checked at most every 2 s while no frame has arrived, so the dock can say
    // why instead of looking stalled.
    qint64 m_canvasCheckMs = 0;
    bool m_canvasOff = false;
    int m_reenableAttempts = 0;
    double m_fps = 0.0;
    int m_logSeconds = 0;

    std::atomic<bool> m_demand{false};
    std::atomic<bool> m_showing{false};
    std::atomic<quint64> m_serial{0};
    std::atomic<quint64> m_frames{0};
    std::atomic<qint64> m_lastFrameMs{0};
    std::atomic<int> m_width{0};
    std::atomic<int> m_height{0};
    std::atomic<quint64> m_generation{0};
    std::atomic<int> m_lastAcquireCode{0};
    std::atomic<int> m_deviceError{0};
    std::atomic<qint64> m_engineLuid{0};
    std::atomic<qint64> m_qtLuid{0};
    std::atomic<bool> m_luidMismatch{false};

    QElapsedTimer m_fpsClock;
    quint64 m_fpsSerial = 0;

    QString m_statusText = QStringLiteral("vertical preview idle");
    QString m_liveText = QStringLiteral("vertical preview idle");
    QString m_reasonText;
    QString m_detail = QStringLiteral("not probed");
};

// Draws the "vertical" shared ring as an ordinary scene-graph node, so the
// placement boxes and safe-area bands in VerticalPanel.qml render above it.
//
// Ported from TextureItem's engine branch (textureitem.cpp:TextureNode):
// OpenSharedResource1 on Qt's own D3D11 device, OpenSharedFence per consumer,
// Wait before Qt records its draws, Signal(free_value) from afterFrameEnd and
// one generation lease per painted frame. The target's slots are cached per
// (generation, slot) and a retired generation is kept for a few frames because
// the GPU may still be sampling it.
class VerticalTextureItem : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QObject *controller READ controller WRITE setController NOTIFY controllerChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)

public:
    explicit VerticalTextureItem(QQuickItem *parent = nullptr);
    ~VerticalTextureItem() override;

    QObject *controller() const;
    void setController(QObject *controller);

    bool hasFrame() const { return m_hasFrame; }

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~VerticalTextureNode on the render thread.
    void onNodeDestroyed(VerticalTextureNode *node);

signals:
    void controllerChanged();
    void hasFrameChanged();

private slots:
    void onTick();

private:
    void setHasFrame(bool hasFrame);

    VerticalPreviewController *m_controller = nullptr;
    QTimer m_tick;
    bool m_hasFrame = false;
    std::atomic<bool> m_connectedRenderSignals{false};

    // Render-thread-only state.
    VerticalTextureNode *m_node = nullptr;
};
