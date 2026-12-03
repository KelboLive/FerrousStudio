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
            m_bridge->previewSharedDisable();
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
    const qint32 enabled =
        m_bridge->previewSharedEnable(0, 0, FERROUS_PREVIEW_FORMAT_BGRA8);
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
            m_bridge->previewSharedDisable();
            m_enableRequested = false;
        }
        m_supported = false;
        m_unsupported = true;
        updateStatus();
        emit statsChanged();
        return;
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
    if (m_supported && m_enableRequested) {
        const qint64 now = nowMs();
        const qint64 last = m_lastFrameMs.load();
        const qint64 reference = qMax(m_enableRequestedAtMs, last);
        const bool stalled = reference > 0 && (now - reference) > 4000;
        if (stalled && m_reenableAttempts < 2
            && (m_lastReenableMs == 0 || (now - m_lastReenableMs) > 5000)) {
            ++m_reenableAttempts;
            m_lastReenableMs = now;
            m_bridge->previewSharedDisable();
            const qint32 rc =
                m_bridge->previewSharedEnable(0, 0, FERROUS_PREVIEW_FORMAT_BGRA8);
            qInfo().noquote()
                << "[engine-preview] shared ring stalled; re-requested (attempt"
                << m_reenableAttempts << ") ->" << codeText(rc);
            if (rc == FERROUS_OK)
                m_enableRequestedAtMs = now;
            else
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
