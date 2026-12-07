#pragma once

#include <QElapsedTimer>
#include <QObject>
#include <QString>
#include <QTimer>

class EngineBridge;
class EnginePreviewSource;
class VideoProducer;

// Chooses which shared-texture producer the Preview dock draws:
//
//   1. the engine's shared D3D12 ring (BGRA8) once it is enabled and frames
//      actually arrive;
//   2. the local synthetic D3D11 gradient producer while the engine starts,
//      is unsupported, has a mismatched adapter LUID, or stalls;
//   3. the child-HWND preview (PreviewController) if both texture paths fail
//      (signalled as nativeFallbackRequested; Main.qml flips the switch).
//
// The QML TextureItem binds `producer` to this object's `producer` property, so
// the switch is a normal binding update. TextureItem rebuilds its per-producer
// scene-graph resources when the object changes.
class SharedPreviewController : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY enabledChanged)
    // Whether a window currently shows the Preview pane. The engine's ring is a *request*, and a
    // requested ring keeps the program canvas composing; it may only be open while something draws
    // it, or an empty layout burns the GPU on a preview nobody sees (docs/GPU-BUDGET.md).
    Q_PROPERTY(bool paneVisible READ paneVisible WRITE setPaneVisible NOTIFY paneVisibleChanged)
    // Whether the shell's main window is exposed (AUDIT-PREVIEW C5). The ring request is withdrawn
    // while this is false and re-issued on the transition; `paneVisible` stays the dock's own state,
    // so an occluded pane that is shown again restores exactly the request it had.
    Q_PROPERTY(bool windowExposed READ windowExposed NOTIFY windowExposedChanged)
    Q_PROPERTY(bool active READ active NOTIFY statsChanged)
    Q_PROPERTY(bool enginePath READ enginePath NOTIFY statsChanged)
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statsChanged)
    Q_PROPERTY(QString producerInfo READ producerInfo NOTIFY statsChanged)
    Q_PROPERTY(QString formatName READ formatName NOTIFY statsChanged)
    Q_PROPERTY(QString pathText READ pathText NOTIFY statsChanged)
    Q_PROPERTY(quint64 generation READ generation NOTIFY statsChanged)
    Q_PROPERTY(int width READ width NOTIFY statsChanged)
    Q_PROPERTY(int height READ height NOTIFY statsChanged)

    // ---- GPU device epoch / reset banner (M2 stage 5) ---------------------
    // Folded from EngineBridge's `gpu` state (ferrous_engine_stats_json). The
    // banner is app-level and non-blocking; the preview re-opens the new ring
    // generation by itself and the banner hides when it has.
    Q_PROPERTY(bool gpuAvailable READ gpuAvailable NOTIFY gpuStateChanged)
    Q_PROPERTY(quint64 gpuEpoch READ gpuEpoch NOTIFY gpuStateChanged)
    Q_PROPERTY(int gpuResets READ gpuResets NOTIFY gpuStateChanged)
    Q_PROPERTY(bool gpuRecovering READ gpuRecovering NOTIFY gpuStateChanged)
    Q_PROPERTY(bool gpuCpuFallback READ gpuCpuFallback NOTIFY gpuStateChanged)
    Q_PROPERTY(QString gpuReason READ gpuReason NOTIFY gpuStateChanged)
    Q_PROPERTY(bool gpuBannerVisible READ gpuBannerVisible NOTIFY gpuStateChanged)
    Q_PROPERTY(QString gpuBannerText READ gpuBannerText NOTIFY gpuStateChanged)
    Q_PROPERTY(QString gpuBannerDetail READ gpuBannerDetail NOTIFY gpuStateChanged)
    Q_PROPERTY(bool gpuReopenPending READ gpuReopenPending NOTIFY gpuStateChanged)
    Q_PROPERTY(int gpuReopenCount READ gpuReopenCount NOTIFY gpuStateChanged)
    Q_PROPERTY(quint64 gpuOpenGeneration READ gpuOpenGeneration NOTIFY gpuStateChanged)

    Q_PROPERTY(QObject *producer READ producer NOTIFY producerChanged)
    Q_PROPERTY(QObject *localProducer READ localProducer CONSTANT)
    Q_PROPERTY(QObject *engineProducer READ engineProducer CONSTANT)

public:
    explicit SharedPreviewController(EngineBridge *bridge = nullptr,
                                     QObject *parent = nullptr);

    bool enabled() const { return m_enabled; }
    bool paneVisible() const { return m_paneVisible; }
    bool windowExposed() const { return m_windowExposed; }
    bool active() const { return m_active; }
    bool enginePath() const { return m_enginePath; }
    double fps() const { return m_fps; }
    QString statusText() const { return m_statusText; }
    QString producerInfo() const { return m_producerInfo; }
    QString formatName() const;
    QString pathText() const;
    quint64 generation() const;
    int width() const;
    int height() const;
    QObject *producer() const;
    QObject *localProducer() const;
    QObject *engineProducer() const;

    bool gpuAvailable() const { return m_gpuAvailable; }
    quint64 gpuEpoch() const { return m_gpuEpoch; }
    int gpuResets() const { return m_gpuResets; }
    bool gpuRecovering() const { return m_gpuRecovering; }
    bool gpuCpuFallback() const { return m_gpuCpuFallback; }
    QString gpuReason() const { return m_gpuReason; }
    bool gpuBannerVisible() const { return m_gpuBannerVisible; }
    QString gpuBannerText() const { return m_gpuBannerText; }
    QString gpuBannerDetail() const { return m_gpuBannerDetail; }
    bool gpuReopenPending() const;
    int gpuReopenCount() const;
    quint64 gpuOpenGeneration() const;

    // ---- verify-only injection (--verify / --verify-restore) --------------
    // Feeds a synthetic stats document through EngineBridge's parser (the same
    // code path the 1 Hz poll and StatsBridge use), then folds it. No engine, no
    // debug DLL and no FERROUS_FORCE_DEVICE_LOSS needed.
    Q_INVOKABLE bool verifyInjectGpuStats(int epoch, bool recovering,
                                          bool cpuFallback = false,
                                          const QString &reason = QString(),
                                          int resets = -1);
    // Ends the verify hold so the live 1 Hz stats fold resumes.
    Q_INVOKABLE void verifyReleaseGpuHold();
    // Simulates the scene-graph consumer reporting a frame of `generation` (the
    // EnginePreviewSource render-thread report), which is what a real re-open
    // ends with. Returns the generation the source now reports.
    Q_INVOKABLE quint64 verifyNoteEngineFrame(quint64 generation);
    Q_INVOKABLE QString gpuReport() const;

    EnginePreviewSource *engineSource() const { return m_engine; }

    void setEnabled(bool enabled);
    void setPaneVisible(bool visible);
    // The shell window's exposure (EngineBridge::previewExposureChanged). Withdraws/re-requests the
    // ring through the same path setPaneVisible uses; the dock's own visibility is untouched.
    void setWindowExposed(bool exposed);

    // Diagnostic: switch the local producer format without restarting the
    // shell. Accepted: "bgra8" (default), "rgba16f", "rgba8". The engine path
    // is BGRA8-only; the local format is kept for the fallback.
    Q_INVOKABLE void setFormat(const QString &name);

signals:
    void enabledChanged();
    void paneVisibleChanged();
    void windowExposedChanged();
    void statsChanged();
    void producerChanged();
    // The GPU epoch/recovery state or the banner text moved.
    void gpuStateChanged();
    // Both GPU texture paths are unavailable; Main.qml should show the
    // child-HWND fallback instead of a permanent black rectangle.
    void nativeFallbackRequested();

private slots:
    void onStatsTick();
    void foldGpuState();

private:
    // Whether the engine still needs to compose/read back a CPU preview for
    // this shell. Off while the shared ring is the source: the pane draws that
    // texture and nobody reads the 1280-px BGRA frame. On again before any
    // path that actually needs CPU frames (the local producer, a native
    // child-HWND fallback, a disabled preview, or an unsupported ring).
    void applyCpuPreview(bool wanted, bool force = false);
    bool ringIsSource() const;
    // The pane is both docked and on a window that can draw. Every request decision uses this,
    // never `m_paneVisible` alone: an exposed-again pane must re-issue exactly the show request.
    bool paneShown() const { return m_paneVisible && m_windowExposed; }
    // One place for "withdraw/restore the ring and the local producer for the current pane state".
    void applyPaneState();

    EngineBridge *m_bridge = nullptr;
    VideoProducer *m_local = nullptr;
    EnginePreviewSource *m_engine = nullptr;
    QTimer m_statsTimer;
    QElapsedTimer m_started;

    bool m_enabled = true;
    // Default true so behaviour matches a shell that never sets it; Main.qml binds it to the Preview
    // dock's effective visibility and pushes false as soon as the pane is closed.
    bool m_paneVisible = true;
    // Default true for the same reason: EngineBridge pushes the real state on the first exposure
    // evaluation, and a shell without the signal keeps the old behaviour.
    bool m_windowExposed = true;
    bool m_active = false;
    bool m_enginePath = false;
    bool m_nativeRequested = false;
    double m_fps = 0.0;
    QString m_statusText = QStringLiteral("shared texture starting");
    QString m_producerInfo = QStringLiteral("producer not started");

    bool m_gpuAvailable = false;
    quint64 m_gpuEpoch = 0;
    int m_gpuResets = 0;
    bool m_gpuRecovering = false;
    bool m_gpuCpuFallback = false;
    QString m_gpuReason;
    bool m_gpuBannerVisible = false;
    QString m_gpuBannerText;
    QString m_gpuBannerDetail;
    quint64 m_verifySerial = 0;
    bool m_verifyGpuHold = false;

    // Last CPU preview state sent to the engine: -1 unknown/needs re-send,
    // 0 off, 1 on, -2 the DLL has no ferrous_preview_set_config.
    int m_cpuPreview = -1;
    quint64 m_cpuPreviewEpoch = 0;
};
