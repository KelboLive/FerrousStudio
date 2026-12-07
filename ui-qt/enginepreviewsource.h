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
    //
    // The re-open itself belongs to the scene-graph render thread, which is the
    // only side that may take a lease: a probe acquire here used to take a
    // consumer index of its own and release it without raising the slot's
    // fence, leaving that slot's producer wait unsignalled forever (see
    // docs/wip/perf/PREVIEW-CADENCE-ATTEMPT.md, attempt 3). noteFrame clears
    // the pending flag when the pane draws a frame after the epoch change;
    // poll() ends the wait early only for a definitive "no ring" answer.
    void noteGpuState(quint64 epoch, bool recovering);
    // The rebuild reported the CPU compositor (`gpu.cpu_fallback`): there is no ring behind this
    // epoch, so the pending re-open ends without an acquire. Called from the stats fold.
    void noteNoRing(const QString &reason);
    bool recovering() const { return m_recovering; }
    bool reopenPending() const { return m_reopenPending.load(std::memory_order_acquire); }
    int reopenCount() const { return m_reopenCount; }
    quint64 reopenedGeneration() const
    {
        return m_reopenedGeneration.load(std::memory_order_acquire);
    }
    quint64 reopenFromGeneration() const
    {
        return m_reopenFromGeneration.load(std::memory_order_relaxed);
    }
    quint64 gpuEpoch() const { return m_gpuEpoch.load(std::memory_order_relaxed); }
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
    // ring it was drawing before the reset. `m_reopenPending` and the two
    // generations are touched by noteFrame on the scene-graph render thread as
    // well, so they are atomics (the rest is GUI-thread only).
    std::atomic<quint64> m_gpuEpoch{0};
    bool m_recovering = false;
    std::atomic<bool> m_reopenPending{false};
    int m_reopenCount = 0;
    int m_reopenAttempts = 0; // 250 ms poll ticks the re-open has been pending
    std::atomic<quint64> m_reopenFromGeneration{0};
    std::atomic<quint64> m_reopenedGeneration{0};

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
