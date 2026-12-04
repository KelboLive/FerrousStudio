#pragma once

#include <QElapsedTimer>
#include <QObject>
#include <QString>
#include <QTimer>

#include <atomic>
#include <cstdint>

class EngineBridge;

// GUI-thread controller for the engine's shared D3D12 preview ring.
//
// It probes ferrous_preview_shared_supported() once the engine is ready,
// enables BGRA8, and tracks whether frames are actually arriving. The actual
// acquire/OpenSharedResource1/Wait/Signal work happens in TextureItem on the
// scene-graph render thread; that path reports counters and failures here
// through atomics only, so no QObject state is touched cross-thread.
//
// A ring generation changes when the compositor is recreated (video resize,
// settings apply, shared mode re-enabled). The consumer keeps sampling the
// previous slot until the first slot of the new generation has been opened, so
// a resize never blanks the preview.
class EnginePreviewSource : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY enabledChanged)
    Q_PROPERTY(bool supported READ supported NOTIFY statsChanged)
    Q_PROPERTY(bool active READ active NOTIFY statsChanged)
    Q_PROPERTY(bool available READ available NOTIFY statsChanged)
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(quint64 serial READ serial NOTIFY statsChanged)
    Q_PROPERTY(int width READ width NOTIFY statsChanged)
    Q_PROPERTY(int height READ height NOTIFY statsChanged)
    Q_PROPERTY(int slot READ slot NOTIFY statsChanged)
    Q_PROPERTY(quint64 generation READ generation NOTIFY statsChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statsChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY statsChanged)

public:
    explicit EnginePreviewSource(EngineBridge *bridge, QObject *parent = nullptr);

    EngineBridge *bridge() const { return m_bridge; }

    bool enabled() const { return m_enabled; }
    bool supported() const { return m_supported; }
    bool unsupported() const { return m_unsupported; }
    bool luidMismatch() const { return m_luidMismatchFlag.load(std::memory_order_relaxed); }
    bool deviceFailed() const { return m_deviceError.load(std::memory_order_relaxed) != 0; }
    bool active() const;
    bool available() const { return active(); }
    double fps() const { return m_fps; }
    quint64 serial() const { return m_serial.load(std::memory_order_relaxed); }
    int width() const { return m_width.load(std::memory_order_relaxed); }
    int height() const { return m_height.load(std::memory_order_relaxed); }
    int slot() const { return m_slot.load(std::memory_order_relaxed); }
    quint64 generation() const { return m_generation.load(std::memory_order_relaxed); }
    QString statusText() const { return m_statusText; }
    QString detail() const { return m_detail; }

    void setEnabled(bool enabled);

    // ---- Device epoch / GPU reset (M2 stage 5) ----------------------------
    // GUI thread, folded from the stats `gpu` object once per preview tick.
    // `epoch` changes only on a compositor rebuild: every handle opened from
    // the old device is dead, so the generation this consumer drew is recorded
    // and the newest ring is re-acquired as soon as the engine has published
    // it. While `recovering` is true nothing is acquired (the rebuild has not
    // finished) and the last engine texture stays on screen.
    void noteGpuState(quint64 epoch, bool recovering);
    bool recovering() const { return m_recovering; }
    bool reopenPending() const { return m_reopenPending; }
    int reopenCount() const { return m_reopenCount; }
    quint64 reopenedGeneration() const { return m_reopenedGeneration; }
    quint64 reopenFromGeneration() const { return m_reopenFromGeneration; }
    quint64 gpuEpoch() const { return m_gpuEpoch; }
    // One-line state for the verify log.
    QString reopenText() const;

    // Render-thread reporting. These only touch atomics.
    void noteFrame(quint64 serial, int width, int height, quint32 slot,
                   quint64 generation);
    void noteAcquireFailure(int code);
    void noteLuidMismatch(qint64 engineLuid, qint64 qtLuid);
    void noteDeviceError(int hresult);

signals:
    void enabledChanged();
    void statsChanged();

private slots:
    void poll();

private:
    void probeAndEnable();
    void updateStatus();
    void tryReopenGeneration();
    static qint64 nowMs();

    EngineBridge *m_bridge = nullptr;
    QTimer m_pollTimer;

    bool m_enabled = true;
    bool m_supported = false;
    bool m_unsupported = false;
    bool m_enableRequested = false;
    bool m_probeFailed = false;
    quint64 m_epoch = 0;
    qint64 m_enableRequestedAtMs = 0;
    qint64 m_lastReenableMs = 0;
    int m_reenableAttempts = 0;

    // M2 stage 5: the device epoch the preview follows and the re-open of the
    // ring it was drawing before the reset. GUI-thread state only.
    quint64 m_gpuEpoch = 0;
    bool m_recovering = false;
    bool m_reopenPending = false;
    int m_reopenCount = 0;
    int m_reopenAttempts = 0;
    quint64 m_reopenFromGeneration = 0;
    quint64 m_reopenedGeneration = 0;

    std::atomic<quint64> m_serial{0};
    std::atomic<quint64> m_frames{0};
    std::atomic<qint64> m_lastFrameMs{0};
    std::atomic<int> m_width{0};
    std::atomic<int> m_height{0};
    std::atomic<int> m_slot{-1};
    std::atomic<quint64> m_generation{0};
    std::atomic<int> m_lastAcquireCode{0};
    std::atomic<int> m_deviceError{0};
    std::atomic<qint64> m_engineLuid{0};
    std::atomic<qint64> m_qtLuid{0};
    std::atomic<bool> m_luidMismatchFlag{false};

    QElapsedTimer m_fpsClock;
    quint64 m_fpsSerial = 0;
    double m_fps = 0.0;
    QString m_statusText = QStringLiteral("engine shared preview idle");
    QString m_detail = QStringLiteral("not probed");
};
