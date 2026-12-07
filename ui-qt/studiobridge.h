#pragma once

#include <QElapsedTimer>
#include <QObject>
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
class StudioTextureNode;

struct FerrousSharedPreview;

// Studio mode in the Qt shell (docs/PLAN-STUDIO-RENDER.md, docs/wip/ui-parity/STUDIO-MODE.md).
//
// The engine owns studio state (the preview/program pair) and publishes the preview scene on the
// "preview" shared-ring target. This object is the GUI-thread half:
//
//   * it reads ferrous_studio_state_json() at 2 Hz (never per frame, never a new timer per pane)
//     and mirrors `available` / `enabled` / `preview_scene` / `program_scene` / `recovering`;
//   * it writes through ferrous_studio_set_enabled, ferrous_scene_set_preview and
//     ferrous_studio_trigger, then re-reads the state so the UI always shows the engine's answer;
//   * it requests the "preview" shared target only while a window shows the pane, the same
//     demand rule the program and vertical rings follow (docs/GPU-BUDGET.md: a requested ring keeps
//     a target composing, so nothing may ask for one nobody draws);
//   * it is the controller StudioTextureItem talks to on the scene-graph render thread (acquire /
//     release / noteFrame touch atomics only).
//
// Fallbacks: an engine without the studio exports, a CPU compositor (`available:false`) or a
// missing "preview" target leaves studio mode off with a reason instead of a dead control. Nothing
// here composes, reads back or copies a frame; the pane draws the engine's shared BGRA8 ring.
class StudioBridge final : public QObject
{
    Q_OBJECT

    // True when the loaded ferrous_ffi.dll exports all four studio entry points.
    Q_PROPERTY(bool ffiAvailable READ ffiAvailable NOTIFY stateChanged)
    // The engine's own `available`: a preview target this shell can display. False on a CPU
    // compositor, and while the compositor is being rebuilt (the state read clears it).
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    // Studio mode as the engine reports it (off by default; never turned on by the shell).
    Q_PROPERTY(bool enabled READ enabled NOTIFY stateChanged)
    Q_PROPERTY(bool recovering READ recovering NOTIFY stateChanged)
    Q_PROPERTY(QString previewScene READ previewScene NOTIFY stateChanged)
    Q_PROPERTY(QString programScene READ programScene NOTIFY stateChanged)
    Q_PROPERTY(int previewIndex READ previewIndex NOTIFY stateChanged)
    Q_PROPERTY(int programIndex READ programIndex NOTIFY stateChanged)
    // Why the control is disabled / why the pane has no picture. Empty in a healthy live state.
    Q_PROPERTY(QString reason READ reason NOTIFY stateChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)

    // Whether a window currently shows the studio pane. Same contract as the Preview dock's
    // `paneVisible`: the ring is a request, so it is only made while something draws it.
    Q_PROPERTY(bool paneVisible READ paneVisible WRITE setPaneVisible NOTIFY paneVisibleChanged)
    // The DLL exports the target-named preview calls ("preview" ring).
    Q_PROPERTY(bool targetResolved READ targetResolved NOTIFY statsChanged)
    Q_PROPERTY(bool live READ live NOTIFY statsChanged)
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(int width READ width NOTIFY statsChanged)
    Q_PROPERTY(int height READ height NOTIFY statsChanged)
    Q_PROPERTY(quint64 generation READ generation NOTIFY statsChanged)
    Q_PROPERTY(quint64 frames READ frames NOTIFY statsChanged)

public:
    explicit StudioBridge(EngineBridge *bridge, QObject *parent = nullptr);

    EngineBridge *bridge() const { return m_bridge; }

    bool ffiAvailable() const { return m_ffiAvailable; }
    bool available() const { return m_available; }
    bool enabled() const { return m_enabled; }
    bool recovering() const { return m_recovering; }
    QString previewScene() const { return m_previewScene; }
    QString programScene() const { return m_programScene; }
    int previewIndex() const { return m_previewIndex; }
    int programIndex() const { return m_programIndex; }
    QString reason() const { return m_reason; }
    QString statusText() const { return m_statusText; }
    QString detail() const { return m_detail; }

    bool paneVisible() const { return m_paneVisible; }
    bool targetResolved() const;
    bool live() const;
    double fps() const { return m_fps; }
    int width() const { return m_width.load(std::memory_order_relaxed); }
    int height() const { return m_height.load(std::memory_order_relaxed); }
    quint64 generation() const { return m_generation.load(std::memory_order_relaxed); }
    quint64 frames() const { return m_frames.load(std::memory_order_relaxed); }

    void setPaneVisible(bool visible);

    // Studio mode on/off. On is refused locally (with `reason`) while the engine reports the
    // preview target unavailable, so a CPU fallback can never show a dead "on" toggle. Off is
    // always allowed and always withdraws the preview ring.
    Q_INVOKABLE void setEnabled(bool enabled);
    // The preview scene, by name. Refused while studio mode is off (the engine says so too).
    Q_INVOKABLE void setPreviewScene(const QString &name);
    // Take: the preview becomes the program and the preview becomes the old program, through the
    // collection's own transition. Refused while studio mode is off.
    Q_INVOKABLE void take();
    // One state read. The 500 ms timer calls this; so do the write paths above.
    Q_INVOKABLE void refresh();

    // ---- render thread (StudioTextureItem) --------------------------------
    // Answered from atomics: the render thread never reads a QObject property.
    bool demandSignal() const { return m_demand.load(std::memory_order_relaxed); }
    bool showing() const { return m_showing.load(std::memory_order_relaxed); }
    // ferrous_preview_shared_acquire_target(handle, "preview", out).
    qint32 acquire(FerrousSharedPreview *out);
    // ferrous_preview_shared_release(handle, generation); generations are process-unique.
    void release(quint64 generation);
    // Reporting only touches atomics (no QObject state cross-thread).
    void noteFrame(quint64 serial, int width, int height, quint32 slot, quint64 generation);
    void noteAcquireFailure(int code);
    void noteLuidMismatch(qint64 engineLuid, qint64 qtLuid);
    void noteDeviceError(int hresult);

signals:
    void stateChanged();
    void statsChanged();
    void paneVisibleChanged();

private slots:
    void poll();

private:
    void applyState(const QString &json);
    void requestTarget();
    void withdrawTarget();
    void updatePublishState();
    void resetRingStats();
    void noteError(qint32 code, const QString &what);
    void clearWriteError();

    EngineBridge *m_bridge = nullptr;
    QTimer m_pollTimer;

    bool m_ffiAvailable = false;
    bool m_available = false;
    bool m_enabled = false;
    bool m_recovering = false;
    bool m_paneVisible = false;
    QString m_previewScene;
    QString m_programScene;
    int m_previewIndex = -1;
    int m_programIndex = -1;
    QString m_reason;
    QString m_statusText = QStringLiteral("studio mode off");
    QString m_detail = QStringLiteral("not read yet");
    // The last failed write's text, kept for a few seconds so the 2 Hz state read cannot overwrite
    // the engine's message with the plain state reason before the user sees it.
    QString m_writeError;
    qint64 m_writeErrorMs = 0;

    // Ring request (GUI thread).
    bool m_targetRequested = false;
    bool m_targetFailed = false;
    QString m_targetReason;
    quint64 m_engineEpoch = 0;
    quint64 m_gpuEpoch = 0;
    qint64 m_requestedAtMs = 0;
    qint64 m_lastReenableMs = 0;
    int m_reenableAttempts = 0;
    double m_fps = 0.0;
    int m_logSeconds = 0;

    // Render-thread-visible state.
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
};

// Draws the engine's "preview" shared ring (studio mode) as an ordinary scene-graph node, so QML
// overlays render above it. This is the same consumer protocol as VerticalTextureItem
// (OpenSharedResource1 on Qt's D3D11 device, OpenSharedFence per consumer, Wait before Qt records
// its draws, Signal(free_value) from afterFrameEnd, one generation lease per painted frame); it is
// a separate class only because the existing item is fixed to the "vertical" target. See
// docs/wip/ui-parity/STUDIO-MODE.md for the placement decision and what to build/verify.
class StudioTextureItem : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QObject *controller READ controller WRITE setController NOTIFY controllerChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)

public:
    explicit StudioTextureItem(QQuickItem *parent = nullptr);
    ~StudioTextureItem() override;

    QObject *controller() const;
    void setController(QObject *controller);

    bool hasFrame() const { return m_hasFrame; }

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~StudioTextureNode on the render thread.
    void onNodeDestroyed(StudioTextureNode *node);

signals:
    void controllerChanged();
    void hasFrameChanged();

private slots:
    void onTick();

private:
    void setHasFrame(bool hasFrame);

    StudioBridge *m_controller = nullptr;
    QTimer m_tick;
    bool m_hasFrame = false;
    std::atomic<bool> m_connectedRenderSignals{false};

    // Render-thread-only state.
    StudioTextureNode *m_node = nullptr;
};
