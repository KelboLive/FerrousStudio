#include "enginepreviewsource.h"
#include "enginebridge.h"

#include <QDebug>

#include <chrono>

namespace {

qint64 steadyNowMs()
{
    using namespace std::chrono;
    return duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count();
}

QString codeText(qint32 code)
{
    switch (code) {
    case FERROUS_OK: return QStringLiteral("OK");
    case FERROUS_E_INVALID: return QStringLiteral("invalid (-1)");
    case FERROUS_E_NOT_RUNNING: return QStringLiteral("not running (-2)");
    case FERROUS_E_BUSY: return QStringLiteral("busy (-3)");
    case FERROUS_E_ENGINE: return QStringLiteral("engine (-4)");
    case FERROUS_E_PANIC: return QStringLiteral("panic (-5)");
    case FERROUS_E_UNSUPPORTED: return QStringLiteral("unsupported (-6)");
    case FERROUS_E_TIMEOUT: return QStringLiteral("timeout (-7)");
    case FERROUS_E_AGAIN: return QStringLiteral("again (-8)");
    default: return QStringLiteral("code %1").arg(code);
    }
}

} // namespace

EnginePreviewSource::EnginePreviewSource(EngineBridge *bridge, QObject *parent)
    : QObject(parent)
    , m_bridge(bridge)
{
    m_fpsClock.start();
    m_pollTimer.setInterval(250);
    connect(&m_pollTimer, &QTimer::timeout, this, &EnginePreviewSource::poll);
    m_pollTimer.start();
}

qint64 EnginePreviewSource::nowMs()
{
    return steadyNowMs();
}

bool EnginePreviewSource::active() const
{
    if (!m_enabled || !m_supported)
        return false;
    if (m_luidMismatchFlag.load(std::memory_order_relaxed))
        return false;
    if (m_serial.load(std::memory_order_relaxed) == 0)
        return false;
    const qint64 last = m_lastFrameMs.load(std::memory_order_relaxed);
    return last > 0 && (nowMs() - last) < 3000;
}

void EnginePreviewSource::setEnabled(bool enabled)
{
    if (m_enabled == enabled)
        return;
    m_enabled = enabled;

    if (!enabled) {
        if (m_bridge && m_enableRequested) {
            // Withdraw only the Preview dock's interest: an open projector keeps the program ring
            // requested (EngineBridge counts the owners).
            m_bridge->previewSharedDisableFor(EngineBridge::PreviewPaneRing);
            m_enableRequested = false;
        }
        m_supported = false;
        m_unsupported = false;
        m_probeFailed = false;
        m_enableRequestedAtMs = 0;
        m_lastReenableMs = 0;
        m_reenableAttempts = 0;
        m_fps = 0.0;
        qInfo().noquote() << "[engine-preview] disabled";
        m_reopenPending.store(false, std::memory_order_release);
        m_reopenedGeneration.store(0, std::memory_order_relaxed);
    } else {
        // Re-probe against the current engine on the next tick.
        m_epoch = 0;
        m_unsupported = false;
        m_probeFailed = false;
        qInfo().noquote() << "[engine-preview] enabled";
    }

    updateStatus();
    emit enabledChanged();
    emit statsChanged();
    if (enabled)
        poll();
}

void EnginePreviewSource::noteGpuState(quint64 epoch, bool recovering)
{
    const bool wasRecovering = m_recovering;
    m_recovering = recovering;

    if (epoch != 0 && epoch != m_gpuEpoch.load(std::memory_order_relaxed)) {
        const quint64 previous = m_gpuEpoch.exchange(epoch, std::memory_order_relaxed);
        if (previous != 0) {
            // The compositor was rebuilt: the generation this consumer drew
            // was retired with the old device. The render thread releases its
            // per-frame lease in afterFrameEnd and reports the newest ring
            // generation through noteFrame once it has opened one; that report
            // is what ends the pending state, so nothing is acquired here.
            m_reopenFromGeneration.store(
                m_generation.load(std::memory_order_relaxed), std::memory_order_relaxed);
            m_reopenedGeneration.store(0, std::memory_order_relaxed);
            m_reopenPending.store(true, std::memory_order_release);
            m_reopenAttempts = 0;
            // A failure code from before the reset says nothing about the new
            // ring; only an acquire attempted after this point may end the wait.
            m_lastAcquireCode.store(0, std::memory_order_relaxed);
            ++m_reopenCount;
            qWarning().noquote()
                << "[engine-preview] gpu epoch" << previous << "->" << epoch
                << "| generation" << m_generation.load(std::memory_order_relaxed)
                << "is dead; re-acquiring the newest ring";
        } else {
            qInfo().noquote() << "[engine-preview] gpu epoch baseline" << epoch;
        }
    }

    if (recovering) {
        // Keep the last engine texture on screen: the rebuild has not published
        // the new ring yet, so there is nothing to acquire.
        if (!m_reopenPending.load(std::memory_order_relaxed) && m_gpuEpoch.load() != 0
            && m_reopenCount > 0) {
            m_reopenPending.store(true, std::memory_order_release);
            m_reopenAttempts = 0;
        }
        return;
    }

    if (wasRecovering)
        emit statsChanged();
}

void EnginePreviewSource::noteNoRing(const QString &reason)
{
    // While the rebuild is still running the banner already says so; the re-open question only
    // starts once it ends (and a rebuild can report the CPU compositor then change its mind).
    if (m_recovering)
        return;
    if (!m_reopenPending.load(std::memory_order_acquire))
        return;
    m_reopenPending.store(false, std::memory_order_release);
    m_reopenedGeneration.store(0, std::memory_order_relaxed);
    qWarning().noquote()
        << "[engine-preview] no shared ring after the gpu reset ("
        << (reason.isEmpty() ? QStringLiteral("CPU compositor") : reason)
        << "); staying on the local producer";
    emit statsChanged();
}

QString EnginePreviewSource::reopenText() const
{
    return QStringLiteral("gpu_epoch=%1 recovering=%2 reopen_pending=%3 reopens=%4 "
                          "from_gen=%5 opened_gen=%6 generation=%7 attempts=%8")
        .arg(m_gpuEpoch.load(std::memory_order_relaxed))
        .arg(m_recovering ? 1 : 0)
        .arg(m_reopenPending.load(std::memory_order_acquire) ? 1 : 0)
        .arg(m_reopenCount)
        .arg(m_reopenFromGeneration.load(std::memory_order_relaxed))
        .arg(m_reopenedGeneration.load(std::memory_order_acquire))
        .arg(m_generation.load(std::memory_order_relaxed))
        .arg(m_reopenAttempts);
}

void EnginePreviewSource::probeAndEnable()
{
    if (!m_bridge)
        return;

    const qint32 supported = m_bridge->previewSharedSupported();
    if (supported == FERROUS_E_AGAIN || supported == FERROUS_E_BUSY) {
        m_probeFailed = true;
        m_detail = QStringLiteral("supported -> %1 (retry)").arg(codeText(supported));
        return;
    }
    if (supported < 0) {
        m_supported = false;
        m_unsupported = true;
        m_probeFailed = false;
        m_detail = QStringLiteral("ferrous_preview_shared_supported -> %1")
                       .arg(codeText(supported));
        qWarning().noquote() << "[engine-preview]" << m_detail;
        return;
    }
    // supported == 0 can mean "the render thread has not created the compositor
    // yet" (the support record starts empty), so do not give up here. enable()
    // is authoritative: it returns FERROUS_E_UNSUPPORTED only when the renderer
    // is known not to be Direct3D 12.
    if (supported == 0)
        qInfo().noquote() << "[engine-preview] support not reported yet; trying enable";

    // BGRA8 only: RGBA16F is reserved for the future HDR canvas and returns
    // FERROUS_E_UNSUPPORTED. The ring is allocated at the compositor canvas
    // size; 0x0 are hints, not a resize request.
    const qint32 enabled = m_bridge->previewSharedEnableFor(
        EngineBridge::PreviewPaneRing, 0, 0, FERROUS_PREVIEW_FORMAT_BGRA8);
    if (enabled == FERROUS_OK) {
        m_supported = true;
        m_unsupported = false;
        m_probeFailed = false;
        m_enableRequested = true;
        m_enableRequestedAtMs = nowMs();
        m_reenableAttempts = 0;
        m_lastReenableMs = 0;
        m_detail = QStringLiteral("ferrous_preview_shared_enable(BGRA8) -> OK");
        qInfo().noquote() << "[engine-preview] shared BGRA8 ring requested";
        return;
    }

    if (enabled == FERROUS_E_AGAIN || enabled == FERROUS_E_BUSY) {
        m_probeFailed = true;
        m_detail = QStringLiteral("enable -> %1 (retry)").arg(codeText(enabled));
        return;
    }

    m_supported = false;
    m_unsupported = true;
    m_probeFailed = false;
    m_detail = QStringLiteral("ferrous_preview_shared_enable -> %1")
                   .arg(codeText(enabled));
    qWarning().noquote() << "[engine-preview]" << m_detail;
}

void EnginePreviewSource::poll()
{
    if (!m_bridge) {
        m_statusText = QStringLiteral("engine shared: bridge unavailable");
        return;
    }

    const quint64 epoch = m_bridge->engineEpoch();
    if (epoch != m_epoch) {
        m_epoch = epoch;
        m_supported = false;
        m_unsupported = false;
        m_enableRequested = false;
        m_probeFailed = false;
        m_enableRequestedAtMs = 0;
        m_lastReenableMs = 0;
        m_reenableAttempts = 0;
        m_luidMismatchFlag.store(false);
        m_deviceError.store(0);
        m_lastAcquireCode.store(0);
        m_serial.store(0);
        m_frames.store(0);
        m_lastFrameMs.store(0);
        m_fps = 0.0;
        m_fpsSerial = 0;
        m_fpsClock.restart();
        qInfo().noquote() << "[engine-preview] engine epoch changed ->" << epoch;
    }

    if (!m_enabled) {
        updateStatus();
        return;
    }

    if (!m_bridge->loaded()) {
        m_supported = false;
        updateStatus();
        return;
    }
    if (!m_bridge->ready()) {
        updateStatus();
        return;
    }
    if (!m_bridge->previewSharedResolved()) {
        m_supported = false;
        m_unsupported = true;
        m_detail = QStringLiteral("DLL has no ferrous_preview_shared_* entry points");
        updateStatus();
        return;
    }

    // A LUID mismatch cannot be fixed by re-enabling: the engine and Qt are on
    // different adapters. Disable the ring and stay on the local producer.
    if (m_luidMismatchFlag.load()) {
        if (m_enableRequested) {
            m_bridge->previewSharedDisableFor(EngineBridge::PreviewPaneRing);
            m_enableRequested = false;
        }
        m_supported = false;
        m_unsupported = true;
        updateStatus();
        emit statsChanged();
        return;
    }

    // A re-open after a GPU reset is observed here, never performed here: the scene-graph consumer
    // is the only acquirer (a GUI-thread probe took a consumer index of its own and could not raise
    // the slot's fence when it balanced the lease - PREVIEW-CADENCE-ATTEMPT.md, attempt 3). Its
    // frame report clears the flag; a definitive "no ring" answer means the rebuild fell back to
    // the CPU compositor, so the banner clears and the local producer stays. The 30 s bound keeps a
    // pane that is not drawing from leaving the banner up for the session.
    if (m_reopenPending.load(std::memory_order_acquire)) {
        ++m_reopenAttempts;
        const qint32 reopenCode = m_lastAcquireCode.load(std::memory_order_relaxed);
        // Wait a second before trusting the failure code: the compositor support record is rebuilt
        // with the device, and an acquire that lands mid-rebuild can still answer unsupported.
        if (reopenCode == FERROUS_E_UNSUPPORTED && m_reopenAttempts >= 4) {
            m_reopenPending.store(false, std::memory_order_release);
            m_reopenedGeneration.store(0, std::memory_order_relaxed);
            qWarning().noquote()
                << "[engine-preview] no shared ring after the gpu reset (CPU compositor);"
                   " staying on the local producer";
            emit statsChanged();
        } else if (m_reopenAttempts > 120) {
            m_reopenPending.store(false, std::memory_order_release);
            qWarning().noquote()
                << "[engine-preview] new ring generation did not appear within 30 s;"
                   " leaving it to the stalled-ring re-request";
            emit statsChanged();
        } else if (m_reopenAttempts == 1 || m_reopenAttempts == 8
                   || (m_reopenAttempts % 40) == 0) {
            qInfo().noquote() << "[engine-preview] waiting for the new ring generation |"
                              << (reopenCode == 0 ? QStringLiteral("no acquire yet")
                                                  : codeText(reopenCode))
                              << "| attempt" << m_reopenAttempts;
        }
    }

    // A failed acquire (unsupported) means the compositor dropped the ring;
    // re-probe so a renderer change can recover instead of staying stuck.
    const qint32 acquireCode = m_lastAcquireCode.load();
    if (acquireCode == FERROUS_E_UNSUPPORTED && m_enableRequested) {
        m_supported = false;
        m_enableRequested = false;
        m_unsupported = false;
        m_lastAcquireCode.store(0);
    }

    if (!m_supported && !m_unsupported)
        probeAndEnable();

    // If the ring was enabled but no frame has arrived (or it stalled after a
    // compositor restart), ask for it again a couple of times. disable+enable
    // forces the render thread to build a fresh generation; this recovers from
    // a dropped ring without restarting the engine.
    if (m_supported && m_enableRequested && !m_recovering) {
        const qint64 now = nowMs();
        const qint64 last = m_lastFrameMs.load();
        const qint64 reference = qMax(m_enableRequestedAtMs, last);
        const bool stalled = reference > 0 && (now - reference) > 4000;
        if (stalled && m_reenableAttempts < 2
            && (m_lastReenableMs == 0 || (now - m_lastReenableMs) > 5000)) {
            ++m_reenableAttempts;
            m_lastReenableMs = now;
            // Force a fresh generation for every consumer of the program ring (the dock and any
            // open projector), instead of withdrawing only this owner's interest.
            const qint32 rc = m_bridge->previewSharedReRequestFor(
                EngineBridge::PreviewPaneRing, 0, 0, FERROUS_PREVIEW_FORMAT_BGRA8);
            qInfo().noquote()
                << "[engine-preview] shared ring stalled; re-requested (attempt"
                << m_reenableAttempts << ") ->" << codeText(rc);
            if (rc == FERROUS_OK)
                m_enableRequestedAtMs = now;
            else if (rc != FERROUS_E_AGAIN && rc != FERROUS_E_BUSY)
                m_supported = false;
        }
    }

    const quint64 serial = m_serial.load();
    const qint64 elapsed = m_fpsClock.elapsed();
    if (elapsed >= 1000) {
        if (m_fpsSerial > 0 && serial >= m_fpsSerial)
            m_fps = double(serial - m_fpsSerial) * 1000.0 / double(elapsed);
        else
            m_fps = 0.0;
        m_fpsSerial = serial;
        m_fpsClock.restart();
    }
    if (!active())
        m_fps = 0.0;

    updateStatus();
    emit statsChanged();
}

void EnginePreviewSource::updateStatus()
{
    const qint64 engineLuid = m_engineLuid.load();
    const qint64 qtLuid = m_qtLuid.load();
    QString text;

    if (!m_enabled) {
        text = QStringLiteral("engine shared disabled");
    } else if (!m_bridge || !m_bridge->loaded()) {
        text = QStringLiteral("engine shared: no engine DLL");
    } else if (!m_bridge->ready()) {
        text = QStringLiteral("engine shared: engine starting");
    } else if (m_luidMismatchFlag.load()) {
        text = QStringLiteral("engine shared: LUID mismatch (engine %1, Qt %2)")
                   .arg(engineLuid, 0, 16)
                   .arg(qtLuid, 0, 16);
    } else if (m_deviceError.load() != 0) {
        text = QStringLiteral("engine shared: device error 0x%1")
                   .arg(quint32(m_deviceError.load()), 8, 16, QLatin1Char('0'));
    } else if (m_unsupported) {
        text = QStringLiteral("engine shared unsupported");
    } else if (m_recovering) {
        text = QStringLiteral("engine shared: GPU reset — recovering");
    } else if (m_reopenPending.load(std::memory_order_acquire)) {
        text = QStringLiteral("engine shared: GPU reset — re-opening preview");
    } else if (!m_supported) {
        text = QStringLiteral("engine shared: probing");
    } else if (m_frames.load() == 0) {
        text = QStringLiteral("engine shared: waiting for first frame");
    } else if (!active()) {
        text = QStringLiteral("engine shared stalled");
    } else {
        text = QStringLiteral("engine shared texture · BGRA8 · %1×%2 · %3 fps")
                   .arg(m_width.load())
                   .arg(m_height.load())
                   .arg(m_fps, 0, 'f', 0);
    }

    if (text != m_statusText) {
        m_statusText = text;
        qInfo().noquote() << "[engine-preview]" << text;
    }

    m_detail = QStringLiteral("supported=%1 enabled=%2 frames=%3 serial=%4 gen=%5 "
                              "slot=%6 size=%7x%8 lastAcquire=%9 engineLuid=%10 "
                              "qtLuid=%11 deviceError=%12 | %13")
                   .arg(m_supported ? 1 : 0)
                   .arg(m_enableRequested ? 1 : 0)
                   .arg(m_frames.load())
                   .arg(m_serial.load())
                   .arg(m_generation.load())
                   .arg(m_slot.load())
                   .arg(m_width.load())
                   .arg(m_height.load())
                   .arg(codeText(m_lastAcquireCode.load()))
                   .arg(engineLuid, 0, 16)
                   .arg(qtLuid, 0, 16)
                   .arg(quint32(m_deviceError.load()), 8, 16, QLatin1Char('0'))
                   .arg(m_probeFailed ? QStringLiteral("retrying")
                                      : QStringLiteral("stable"));

    if (m_recovering || m_reopenPending.load(std::memory_order_acquire) || m_reopenCount > 0)
        m_detail += QStringLiteral(" | gpu_epoch=%1 recovering=%2 reopens=%3 opened_gen=%4")
                        .arg(m_gpuEpoch.load(std::memory_order_relaxed))
                        .arg(m_recovering ? 1 : 0)
                        .arg(m_reopenCount)
                        .arg(m_reopenedGeneration.load(std::memory_order_acquire));
}

void EnginePreviewSource::noteFrame(quint64 serial, int width, int height,
                                    quint32 slot, quint64 generation)
{
    m_serial.store(serial, std::memory_order_relaxed);
    m_frames.fetch_add(1, std::memory_order_relaxed);
    m_lastFrameMs.store(nowMs(), std::memory_order_relaxed);
    m_width.store(width, std::memory_order_relaxed);
    m_height.store(height, std::memory_order_relaxed);
    m_slot.store(int(slot), std::memory_order_relaxed);
    m_generation.store(generation, std::memory_order_relaxed);
    m_lastAcquireCode.store(FERROUS_OK, std::memory_order_relaxed);
    m_deviceError.store(0, std::memory_order_relaxed);

    // The scene-graph consumer drew a frame after the epoch change: the re-open is done. Any frame
    // reported from here on was acquired from the generation the rebuilt compositor publishes, so
    // this is the same evidence the GUI probe used to gather - without taking a lease the GUI
    // cannot signal free (see the class comment).
    if (m_reopenPending.load(std::memory_order_acquire)) {
        m_reopenedGeneration.store(generation, std::memory_order_release);
        m_reopenPending.store(false, std::memory_order_release);
        qInfo().noquote() << "[engine-preview] scene-graph consumer opened generation"
                          << generation << "after gpu epoch"
                          << m_gpuEpoch.load(std::memory_order_relaxed);
    }
}

void EnginePreviewSource::noteAcquireFailure(int code)
{
    m_lastAcquireCode.store(code, std::memory_order_relaxed);
}

void EnginePreviewSource::noteLuidMismatch(qint64 engineLuid, qint64 qtLuid)
{
    m_engineLuid.store(engineLuid, std::memory_order_relaxed);
    m_qtLuid.store(qtLuid, std::memory_order_relaxed);
    if (!m_luidMismatchFlag.exchange(true))
        qWarning().noquote() << "[engine-preview] LUID mismatch: engine"
                             << QString::number(engineLuid, 16) << "Qt"
                             << QString::number(qtLuid, 16)
                             << "- falling back to the local producer";
}

void EnginePreviewSource::noteDeviceError(int hresult)
{
    m_deviceError.store(hresult, std::memory_order_relaxed);
    qWarning().noquote() << "[engine-preview] D3D11 error 0x"
                         << QString::number(quint32(hresult), 16)
                         << "- local producer fallback";
}
