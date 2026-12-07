#include "studiobridge.h"

#include "enginebridge.h"
#include "textureitem.h"

#include "ferrous.h"

#include <QDebug>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QQuickWindow>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QtQuick/qsgtexture_platform.h>
#include <rhi/qrhi.h>
#include <rhi/qrhi_platform.h>

#include <d3d11.h>
#include <d3d11_1.h>
#include <d3d11_4.h>
#include <dxgi1_2.h>
#include <wrl/client.h>

#include <atomic>
#include <chrono>
#include <cstring>
#include <utility>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

// The engine's published studio target (docs/PLAN-STUDIO-RENDER.md §2.1/§5). The render lane routes
// this exact string to the main compositor's Preview ring; anything else is FERROUS_E_INVALID.
const char *const kTargetName = "preview";

qint64 steadyNowMs()
{
    using namespace std::chrono;
    return duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count();
}

qint64 luidValue(const LUID &luid)
{
    return (qint64(luid.HighPart) << 32) | qint64(luid.LowPart);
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

QSGTexture *makeRhiTexture(QRhiTexture::Format format, ID3D11Texture2D *native,
                           const QSize &size, QQuickWindow *window, QRhi *rhi)
{
    QRhiTexture *rhiTexture = rhi->newTexture(format, size, 1, {});
    if (!rhiTexture) {
        return nullptr;
    }

    // Native ownership is not taken by QRhiTexture::createFrom(). The node keeps
    // the opened ID3D11Texture2D alive in its slot.
    if (!rhiTexture->createFrom({reinterpret_cast<quint64>(native), 0})) {
        delete rhiTexture;
        return nullptr;
    }

    QSGTexture *qsgTexture = window->createTextureFromRhiTexture(
        rhiTexture, QQuickWindow::TextureIsOpaque);
    if (!qsgTexture) {
        // createTextureFromRhiTexture did not take ownership on failure.
        delete rhiTexture;
    }
    return qsgTexture;
}

} // namespace

// ---------------------------------------------------------------------------
// StudioBridge (GUI thread)
// ---------------------------------------------------------------------------

StudioBridge::StudioBridge(EngineBridge *bridge, QObject *parent)
    : QObject(parent)
    , m_bridge(bridge)
{
    m_fpsClock.start();
    // 2 Hz: the studio state is user-driven, so per-frame polling would be a cost with no benefit
    // (an operator a11y/user action is the only thing that changes it).
    m_pollTimer.setInterval(500);
    connect(&m_pollTimer, &QTimer::timeout, this, &StudioBridge::poll);
    m_pollTimer.start();
    updatePublishState();
    if (m_bridge) {
        m_ffiAvailable = m_bridge->studioFfiAvailable();
        m_engineEpoch = m_bridge->engineEpoch();
        m_gpuEpoch = m_bridge->gpuEpoch();
        qInfo().noquote() << "[studio] bridge:" << (m_ffiAvailable ? "studio FFI available"
                                                                   : "no studio FFI")
                          << "| target:" << (m_bridge->previewSharedTargetResolved() ? "yes"
                                                                                     : "no")
                          << "| poll: 500 ms";
    }
}

bool StudioBridge::targetResolved() const
{
    return m_bridge != nullptr && m_bridge->previewSharedTargetResolved();
}

bool StudioBridge::live() const
{
    if (!m_enabled || !m_paneVisible || !m_available)
        return false;
    if (m_luidMismatch.load(std::memory_order_relaxed))
        return false;
    if (m_deviceError.load(std::memory_order_relaxed) != 0)
        return false;
    if (m_serial.load(std::memory_order_relaxed) == 0)
        return false;
    const qint64 last = m_lastFrameMs.load(std::memory_order_relaxed);
    return last > 0 && (steadyNowMs() - last) < 3000;
}

void StudioBridge::setPaneVisible(bool visible)
{
    if (m_paneVisible == visible)
        return;
    m_paneVisible = visible;
    m_demand.store(m_enabled && m_available && visible, std::memory_order_relaxed);
    if (!visible) {
        m_fps = 0.0;
        withdrawTarget();
    }
    qInfo().noquote() << "[studio] pane" << (visible ? "shown" : "hidden")
                      << "| preview ring" << (m_targetRequested ? "requested" : "withdrawn");
    updatePublishState();
    emit paneVisibleChanged();
    emit statsChanged();
    if (visible)
        poll();
}

void StudioBridge::setEnabled(bool enabled)
{
    if (!m_bridge)
        return;

    // Read first: the click may land before the 2 Hz tick has seen the engine's availability.
    poll();

    if (!m_ffiAvailable) {
        m_writeError = QStringLiteral("this ferrous_ffi.dll has no ferrous_studio_* entry points");
        m_writeErrorMs = steadyNowMs();
        updatePublishState();
        emit stateChanged();
        return;
    }
    if (enabled && !m_available) {
        // CPU fallback or a compositor that cannot share a texture: the engine would refuse this
        // too (FERROUS_E_UNSUPPORTED); refusing here keeps the toggle off and says why.
        m_writeError = QStringLiteral("studio mode needs the GPU compositor; this engine reports "
                                      "its preview target as unavailable");
        m_writeErrorMs = steadyNowMs();
        updatePublishState();
        emit stateChanged();
        return;
    }

    const qint32 code = m_bridge->studioSetEnabled(enabled);
    if (code != FERROUS_OK) {
        noteError(code, enabled ? QStringLiteral("ferrous_studio_set_enabled(1)")
                                : QStringLiteral("ferrous_studio_set_enabled(0)"));
    } else {
        clearWriteError();
        qInfo().noquote() << "[studio]" << (enabled ? "enabled" : "disabled");
    }
    poll();
}

void StudioBridge::setPreviewScene(const QString &name)
{
    if (!m_bridge)
        return;
    if (!m_enabled) {
        m_writeError = QStringLiteral("studio mode is off: the preview scene only exists while it "
                                      "is on");
        m_writeErrorMs = steadyNowMs();
        updatePublishState();
        emit stateChanged();
        return;
    }
    if (name.isEmpty())
        return;
    const qint32 code = m_bridge->sceneSetPreview(name);
    if (code != FERROUS_OK) {
        noteError(code, QStringLiteral("ferrous_scene_set_preview(\"%1\")").arg(name));
    } else {
        clearWriteError();
        qInfo().noquote() << "[studio] preview scene ->" << name;
    }
    poll();
}

void StudioBridge::take()
{
    if (!m_bridge)
        return;
    if (!m_enabled) {
        m_writeError = QStringLiteral("studio mode is off: there is no preview to take");
        m_writeErrorMs = steadyNowMs();
        updatePublishState();
        emit stateChanged();
        return;
    }
    const qint32 code = m_bridge->studioTrigger();
    if (code != FERROUS_OK) {
        noteError(code, QStringLiteral("ferrous_studio_trigger"));
    } else {
        clearWriteError();
        qInfo().noquote() << "[studio] take | preview" << m_previewScene << "-> program";
    }
    poll();
}

void StudioBridge::noteError(qint32 code, const QString &what)
{
    const QString text = m_bridge ? m_bridge->ffiError() : QString();
    m_writeError = QStringLiteral("%1 -> %2%3")
                       .arg(what, codeText(code),
                            text.isEmpty() || text == QLatin1String("no error")
                                ? QString()
                                : QStringLiteral(" (%1)").arg(text));
    m_writeErrorMs = steadyNowMs();
    qWarning().noquote() << "[studio]" << m_writeError;
}

void StudioBridge::clearWriteError()
{
    m_writeError.clear();
    m_writeErrorMs = 0;
}

void StudioBridge::poll()
{
    refresh();
}

void StudioBridge::refresh()
{
    if (!m_bridge) {
        m_statusText = QStringLiteral("studio: no engine bridge");
        m_reason = QStringLiteral("the engine bridge is not available");
        updatePublishState();
        emit stateChanged();
        return;
    }

    // A new engine handle starts with studio mode off and no ring; a compositor rebuild (gpu
    // epoch) retires the generation this pane was drawing but the studio state itself survives
    // (`ferrous_engine_apply_settings` keeps it). So a rebuild only drops the ring request; the
    // state read below keeps the mode and the next tick re-requests on the new generation.
    const quint64 engineEpoch = m_bridge->engineEpoch();
    const quint64 gpuEpoch = m_bridge->gpuEpoch();
    const bool gpuRebuild = gpuEpoch != 0 && m_gpuEpoch != 0 && gpuEpoch != m_gpuEpoch;
    m_gpuEpoch = gpuEpoch;
    if (engineEpoch != m_engineEpoch) {
        const bool first = m_engineEpoch == 0;
        m_engineEpoch = engineEpoch;
        if (m_targetRequested && !first)
            withdrawTarget();
        m_targetRequested = false;
        m_targetFailed = false;
        m_targetReason.clear();
        m_enabled = false;
        m_available = false;
        m_recovering = false;
        m_previewScene.clear();
        m_programScene.clear();
        m_previewIndex = -1;
        m_programIndex = -1;
        clearWriteError();
        resetRingStats();
        qInfo().noquote() << "[studio] engine epoch ->" << engineEpoch
                          << "(re-reading the studio state)";
    } else if (gpuRebuild) {
        if (m_targetRequested)
            withdrawTarget();
        m_targetRequested = false;
        m_targetFailed = false;
        resetRingStats();
        qInfo().noquote() << "[studio] gpu epoch ->" << gpuEpoch
                          << "(re-requesting the preview ring)";
    }

    m_ffiAvailable = m_bridge->studioFfiAvailable();

    if (!m_bridge->loaded()) {
        m_statusText = QStringLiteral("studio: no engine DLL");
        m_reason = QStringLiteral("the engine library is not loaded");
        m_available = false;
        m_enabled = false;
    } else if (!m_ffiAvailable) {
        m_statusText = QStringLiteral("studio: no studio FFI");
        m_reason = QStringLiteral(
            "this ferrous_ffi.dll has no ferrous_studio_state_json / _set_enabled / "
            "ferrous_scene_set_preview / ferrous_studio_trigger");
        m_available = false;
        m_enabled = false;
    } else if (!m_bridge->ready()) {
        // Starting or applying: keep the last reading. The epoch check above already cleared a
        // destroyed handle, and the engine's answer is authoritative once it is back.
        m_statusText = QStringLiteral("studio: waiting for the engine");
    } else {
        QString json;
        const qint32 code = m_bridge->studioStateJson(&json);
        if (code == FERROUS_OK) {
            applyState(json);
        } else if (code == FERROUS_E_AGAIN || code == FERROUS_E_BUSY) {
            m_statusText = QStringLiteral("studio: the engine is busy (%1)").arg(codeText(code));
        } else if (code == FERROUS_E_NOT_RUNNING) {
            m_statusText = QStringLiteral("studio: the engine is not running");
            m_available = false;
        } else {
            m_statusText = QStringLiteral("studio: state read -> %1").arg(codeText(code));
        }
    }

    // ---- the preview ring ---------------------------------------------------
    // Withdraw the request only for a real reason (off, hidden, gone). A transient "not ready"
    // (settings apply) keeps it: the engine re-enables the target on the new render thread's first
    // frame and a withdraw/re-request would buy a second generation for nothing.
    if (m_targetRequested && (!m_enabled || !m_paneVisible || !m_ffiAvailable)) {
        withdrawTarget();
    }

    const bool canRequest = m_enabled && m_available && m_paneVisible && m_bridge->ready()
                            && m_bridge->previewSharedTargetResolved()
                            && !m_luidMismatch.load(std::memory_order_relaxed)
                            && m_deviceError.load(std::memory_order_relaxed) == 0;
    if (canRequest && !m_targetRequested)
        requestTarget();

    // A requested target that never delivers (or stalls after a compositor restart) gets one
    // disable+enable, bounded like the program/vertical panes: the render thread then builds a
    // fresh generation.
    if (m_targetRequested) {
        const qint64 now = steadyNowMs();
        const qint64 last = m_lastFrameMs.load(std::memory_order_relaxed);
        const qint64 reference = qMax(m_requestedAtMs, last);
        const bool stalled = reference > 0 && (now - reference) > 4000;
        if (stalled && m_reenableAttempts < 2
            && (m_lastReenableMs == 0 || (now - m_lastReenableMs) > 5000)) {
            ++m_reenableAttempts;
            m_lastReenableMs = now;
            qInfo().noquote() << "[studio] preview ring stalled; re-requesting (attempt"
                              << m_reenableAttempts << ")";
            withdrawTarget();
            requestTarget();
        }
    }

    // ---- fps (publication rate, from the engine's serial) -------------------
    const quint64 serial = m_serial.load(std::memory_order_relaxed);
    const qint64 elapsed = m_fpsClock.elapsed();
    if (elapsed >= 1000) {
        if (m_fpsSerial > 0 && serial >= m_fpsSerial)
            m_fps = double(serial - m_fpsSerial) * 1000.0 / double(elapsed);
        else
            m_fps = 0.0;
        m_fpsSerial = serial;
        m_fpsClock.restart();
        if (m_paneVisible && ++m_logSeconds % 5 == 0) {
            qInfo().noquote() << "[studio] state |" << m_statusText
                              << "| ring" << width() << "x" << height()
                              << QStringLiteral("%1 fps").arg(m_fps, 0, 'f', 1)
                              << "gen" << quint64(m_generation.load());
        }
    }
    if (!live())
        m_fps = 0.0;
    else if (m_reenableAttempts > 0)
        m_reenableAttempts = 0;

    m_demand.store(m_enabled && m_available && m_paneVisible, std::memory_order_relaxed);
    updatePublishState();
    emit stateChanged();
    emit statsChanged();
}

void StudioBridge::applyState(const QString &json)
{
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    const QJsonObject object = document.object();
    if (object.isEmpty()) {
        m_statusText = QStringLiteral("studio: the state document is not a JSON object");
        return;
    }

    const bool wasEnabled = m_enabled;
    const bool wasAvailable = m_available;
    m_available = object.value(QStringLiteral("available")).toBool(false);
    m_enabled = object.value(QStringLiteral("enabled")).toBool(false);
    m_recovering = object.value(QStringLiteral("recovering")).toBool(false);
    const QJsonValue preview = object.value(QStringLiteral("preview_scene"));
    m_previewScene = preview.isString() ? preview.toString() : QString();
    const QJsonValue program = object.value(QStringLiteral("program_scene"));
    m_programScene = program.isString() ? program.toString() : QString();
    const QJsonValue previewIndex = object.value(QStringLiteral("preview_index"));
    m_previewIndex = previewIndex.isDouble() ? previewIndex.toInt(-1) : -1;
    const QJsonValue programIndex = object.value(QStringLiteral("program_index"));
    m_programIndex = programIndex.isDouble() ? programIndex.toInt(-1) : -1;

    if (wasEnabled != m_enabled) {
        qInfo().noquote() << "[studio] engine says" << (m_enabled ? "enabled" : "off")
                          << "| preview:" << (m_previewScene.isEmpty() ? "-" : m_previewScene)
                          << "| program:" << (m_programScene.isEmpty() ? "-" : m_programScene);
    }
    if (wasAvailable != m_available) {
        qInfo().noquote() << "[studio] available ->" << (m_available ? "true" : "false")
                          << (m_available ? QString()
                                          : QStringLiteral("(no preview target: CPU fallback or "
                                                           "no shared ring)"));
    }
}

void StudioBridge::requestTarget()
{
    if (!m_bridge)
        return;

    // BGRA8 only; 0x0 are hints (the ring is allocated at the program canvas size). EngineBridge
    // sets the 30 fps / one-consumer defaults the plan gives the preview target.
    const qint32 code = m_bridge->previewSharedEnableTarget(
        QString::fromLatin1(kTargetName), 0, 0, FERROUS_PREVIEW_FORMAT_BGRA8);

    switch (code) {
    case FERROUS_OK:
        if (!m_targetRequested)
            qInfo().noquote() << "[studio] \"preview\" shared ring requested (BGRA8, 30 fps)";
        m_targetRequested = true;
        m_targetFailed = false;
        m_requestedAtMs = steadyNowMs();
        m_targetReason.clear();
        return;
    case FERROUS_E_AGAIN:
    case FERROUS_E_BUSY:
        // The engine is starting or a command owns it: the 500 ms tick retries.
        m_targetReason = QStringLiteral("the engine has not published the studio preview ring yet "
                                        "(%1)").arg(codeText(code));
        return;
    case FERROUS_E_UNSUPPORTED:
        m_targetRequested = false;
        m_targetFailed = true;
        m_targetReason = QStringLiteral(
            "this engine does not publish the \"preview\" shared target yet "
            "(ferrous_preview_shared_enable_target(\"preview\") -> unsupported (-6))");
        qWarning().noquote() << "[studio]" << m_targetReason;
        return;
    case FERROUS_E_INVALID:
        m_targetRequested = false;
        m_targetFailed = true;
        m_targetReason = QStringLiteral(
            "the engine rejected the \"preview\" target name (invalid (-1))");
        qWarning().noquote() << "[studio]" << m_targetReason;
        return;
    default:
        m_targetRequested = false;
        m_targetFailed = true;
        m_targetReason = QStringLiteral(
            "ferrous_preview_shared_enable_target(\"preview\") -> %1").arg(codeText(code));
        qWarning().noquote() << "[studio]" << m_targetReason;
        return;
    }
}

void StudioBridge::withdrawTarget()
{
    if (!m_bridge || !m_targetRequested)
        return;
    // A ring a consumer still holds lives until it releases; the last lease is released in
    // StudioTextureNode's afterFrameEnd, so nothing is torn down underneath a submitted frame.
    const qint32 code = m_bridge->previewSharedDisableTarget(QString::fromLatin1(kTargetName));
    if (code != FERROUS_OK && code != FERROUS_E_NOT_RUNNING)
        qInfo().noquote() << "[studio] disable_target ->" << codeText(code);
    m_targetRequested = false;
    m_requestedAtMs = 0;
}

void StudioBridge::resetRingStats()
{
    m_serial.store(0, std::memory_order_relaxed);
    m_frames.store(0, std::memory_order_relaxed);
    m_lastFrameMs.store(0, std::memory_order_relaxed);
    m_width.store(0, std::memory_order_relaxed);
    m_height.store(0, std::memory_order_relaxed);
    m_generation.store(0, std::memory_order_relaxed);
    m_lastAcquireCode.store(0, std::memory_order_relaxed);
    m_deviceError.store(0, std::memory_order_relaxed);
    m_luidMismatch.store(false, std::memory_order_relaxed);
    m_fps = 0.0;
    m_fpsSerial = 0;
    m_fpsClock.restart();
    m_requestedAtMs = 0;
    m_reenableAttempts = 0;
    m_lastReenableMs = 0;
}

void StudioBridge::updatePublishState()
{
    QString status;
    QString reason;

    if (!m_bridge || !m_bridge->loaded()) {
        status = QStringLiteral("studio: no engine DLL");
        reason = QStringLiteral("the engine library is not loaded");
    } else if (!m_ffiAvailable) {
        status = QStringLiteral("studio: no studio FFI");
        reason = QStringLiteral("this ferrous_ffi.dll has no studio mode entry points");
    } else if (!m_bridge->ready()) {
        status = QStringLiteral("studio: waiting for the engine");
        reason = QStringLiteral("waiting for the engine to finish starting");
    } else if (!m_available) {
        status = QStringLiteral("studio: unavailable on this engine");
        reason = QStringLiteral("the engine reports no preview target this shell can display "
                                "(GPU compositor unavailable / CPU fallback)");
    } else if (!m_enabled) {
        status = QStringLiteral("studio mode off");
        reason = QStringLiteral("studio mode is off");
    } else if (m_recovering) {
        status = QStringLiteral("studio: the GPU is recovering");
        reason = QStringLiteral("a GPU device rebuild is in progress; the preview reopens by "
                                "itself");
    } else if (m_targetFailed) {
        status = QStringLiteral("studio: no preview texture");
        reason = m_targetReason.isEmpty()
                     ? QStringLiteral("the engine does not publish the preview shared target")
                     : m_targetReason;
    } else if (!m_paneVisible) {
        status = QStringLiteral("studio: pane hidden");
        reason = QStringLiteral("the preview dock is not on screen, so the preview ring is "
                                "withdrawn");
    } else if (!m_targetRequested) {
        status = QStringLiteral("studio: waiting for the preview ring");
        reason = QStringLiteral("the preview ring is not requested yet");
    } else if (m_serial.load(std::memory_order_relaxed) == 0) {
        status = QStringLiteral("studio: waiting for the first preview frame");
        reason = QStringLiteral("the engine has not published a preview frame yet");
    } else if (!live()) {
        status = QStringLiteral("studio: preview stalled");
        reason = QStringLiteral("the preview ring stopped delivering frames");
    } else {
        status = QStringLiteral("live studio preview \u00b7 BGRA8 \u00b7 %1\u00d7%2 \u00b7 %3 fps")
                     .arg(width())
                     .arg(height())
                     .arg(m_fps, 0, 'f', 0);
        reason.clear();
    }

    m_detail = QStringLiteral("available=%1 enabled=%2 recovering=%3 ffi=%4 "
                              "targetResolved=%5 requested=%6 live=%7 frames=%8 serial=%9 gen=%10 "
                              "size=%11x%12 lastAcquire=%13 luidMatch=%14 deviceError=%15")
                   .arg(m_available ? 1 : 0)
                   .arg(m_enabled ? 1 : 0)
                   .arg(m_recovering ? 1 : 0)
                   .arg(m_ffiAvailable ? 1 : 0)
                   .arg(targetResolved() ? 1 : 0)
                   .arg(m_targetRequested ? 1 : 0)
                   .arg(live() ? 1 : 0)
                   .arg(m_frames.load())
                   .arg(m_serial.load())
                   .arg(m_generation.load())
                   .arg(width())
                   .arg(height())
                   .arg(codeText(m_lastAcquireCode.load()))
                   .arg(m_engineLuid.load() == m_qtLuid.load() ? 1 : 0)
                   .arg(quint32(m_deviceError.load()), 8, 16, QLatin1Char('0'));

    if (status != m_statusText) {
        m_statusText = status;
        if (live())
            qInfo().noquote() << "[studio]" << status;
    }
    // A failed write's own text wins for a few seconds: the 2 Hz read below would otherwise
    // replace "unknown preview scene \"X\"" with "studio mode off" before anyone saw it.
    const bool writeErrorFresh = m_writeErrorMs > 0
                                 && (steadyNowMs() - m_writeErrorMs) < 4000;
    m_reason = writeErrorFresh && !m_writeError.isEmpty() ? m_writeError : reason;
    // The render thread draws only while a frame is live; an empty rect (rather than a hidden
    // item) reveals the notice without stopping the acquire loop that has to recover a stall.
    m_showing.store(live(), std::memory_order_relaxed);
}

qint32 StudioBridge::acquire(FerrousSharedPreview *out)
{
    if (!m_bridge || !demandSignal()) {
        if (out)
            std::memset(out, 0, sizeof(*out));
        return FERROUS_E_AGAIN;
    }
    return m_bridge->previewSharedAcquireTarget(QString::fromLatin1(kTargetName), out);
}

void StudioBridge::release(quint64 generation)
{
    if (!m_bridge || generation == 0)
        return;
    m_bridge->previewSharedRelease(generation);
}

void StudioBridge::noteFrame(quint64 serial, int width, int height, quint32 slot,
                             quint64 generation)
{
    const quint64 seen = m_frames.fetch_add(1, std::memory_order_relaxed) + 1;
    m_serial.store(serial, std::memory_order_relaxed);
    m_lastFrameMs.store(steadyNowMs(), std::memory_order_relaxed);
    m_width.store(width, std::memory_order_relaxed);
    m_height.store(height, std::memory_order_relaxed);
    m_generation.store(generation, std::memory_order_relaxed);
    m_lastAcquireCode.store(FERROUS_OK, std::memory_order_relaxed);
    m_deviceError.store(0, std::memory_order_relaxed);
    if (seen == 1) {
        qInfo().noquote() << "[studio] first preview frame" << width << "x" << height
                          << "slot" << slot << "generation" << generation;
    }
}

void StudioBridge::noteAcquireFailure(int code)
{
    m_lastAcquireCode.store(code, std::memory_order_relaxed);
}

void StudioBridge::noteLuidMismatch(qint64 engineLuid, qint64 qtLuid)
{
    m_engineLuid.store(engineLuid, std::memory_order_relaxed);
    m_qtLuid.store(qtLuid, std::memory_order_relaxed);
    if (!m_luidMismatch.exchange(true)) {
        qWarning().noquote() << "[studio] LUID mismatch: engine"
                             << QString::number(engineLuid, 16) << "Qt"
                             << QString::number(qtLuid, 16)
                             << "- the studio pane keeps its notice";
    }
}

void StudioBridge::noteDeviceError(int hresult)
{
    m_deviceError.store(hresult, std::memory_order_relaxed);
    qWarning().noquote() << "[studio] device error 0x"
                         << QString::number(quint32(hresult), 16)
                         << "- the studio pane keeps its notice";
}

// ---------------------------------------------------------------------------
// QSG node: one opened texture + fence + QSGTexture per (generation, slot).
//
// The protocol is TextureItem's/VerticalTextureNode's engine path verbatim: acquire a slot, wait
// for the shared fence to reach signal_value before Qt samples it, signal free_value from
// afterFrameEnd (after submission) and release the generation.
// ---------------------------------------------------------------------------
class StudioTextureNode : public QSGSimpleTextureNode
{
public:
    struct Slot
    {
        quint64 generation = 0;
        quint32 index = 0;
        QSize size;
        ComPtr<ID3D11Texture2D> texture;
        ComPtr<ID3D11Fence> fence;
        QSGTexture *qsg = nullptr;
        quint64 lastSignalled = 0;
    };

    struct RetiredGeneration
    {
        // Not `slots`: Qt's lowercase `slots` macro expands to nothing and breaks the range-for.
        std::vector<Slot> entries;
        int frames = 0;
    };

    explicit StudioTextureNode(StudioTextureItem *owner, QQuickWindow *window)
        : m_owner(owner)
        , m_window(window)
    {
    }

    QQuickWindow *window() const { return m_window; }

    void setController(StudioBridge *controller) { m_controller = controller; }

    ~StudioTextureNode() override
    {
        if (m_owner)
            m_owner->onNodeDestroyed(this);
        // The RHI may already be gone (releaseResources() did not run): detach without deleting
        // the QSGTexture, but still release the CPU lease so the engine is not held up.
        releasePending();
        clear(false);
    }

    void destroyNow()
    {
        releasePending();
        clear(true);
    }

    qint64 qtLuid() const { return m_qtLuid; }
    bool luidMatches(qint64 engineLuid) const { return engineLuid == m_qtLuid; }
    void noteSuccess() { m_lastSuccessMs = steadyNowMs(); }

    bool ensureDevice(QQuickWindow *window, QString *error)
    {
        if (m_deviceReady)
            return true;

        QRhi *rhi = window ? window->rhi() : nullptr;
        if (!rhi || rhi->backend() != QRhi::D3D11) {
            *error = QStringLiteral("Qt Quick is not using the D3D11 RHI");
            return false;
        }
        const auto *handles =
            static_cast<const QRhiD3D11NativeHandles *>(rhi->nativeHandles());
        auto *device = handles ? static_cast<ID3D11Device *>(handles->dev) : nullptr;
        if (!device) {
            *error = QStringLiteral("QRhi D3D11 native handles have no device");
            return false;
        }

        HRESULT hr = device->QueryInterface(IID_PPV_ARGS(m_device1.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("ID3D11Device1 unavailable (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return false;
        }
        hr = device->QueryInterface(IID_PPV_ARGS(m_device5.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("ID3D11Device5 unavailable (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return false;
        }

        ComPtr<ID3D11DeviceContext> context;
        device->GetImmediateContext(context.GetAddressOf());
        if (!context) {
            *error = QStringLiteral("no immediate D3D11 context");
            return false;
        }
        hr = context.As(&m_context4);
        if (FAILED(hr)) {
            *error = QStringLiteral("ID3D11DeviceContext4 unavailable (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return false;
        }

        ComPtr<IDXGIDevice> dxgiDevice;
        ComPtr<IDXGIAdapter> adapter;
        DXGI_ADAPTER_DESC desc{};
        if (FAILED(device->QueryInterface(IID_PPV_ARGS(dxgiDevice.GetAddressOf())))
            || FAILED(dxgiDevice->GetAdapter(adapter.GetAddressOf()))
            || FAILED(adapter->GetDesc(&desc))) {
            *error = QStringLiteral("could not read the Qt adapter LUID");
            return false;
        }
        m_qtLuid = luidValue(desc.AdapterLuid);
        m_deviceReady = true;
        qInfo().noquote() << "[studio] consumer on Qt adapter LUID"
                          << QString::number(m_qtLuid, 16);
        return true;
    }

    Slot *ensureSlot(const FerrousSharedPreview &preview, QQuickWindow *window, QRhi *rhi,
                     QString *error)
    {
        const QSize size(int(preview.width), int(preview.height));
        if (size.width() <= 0 || size.height() <= 0) {
            *error = QStringLiteral("studio preview has an empty size");
            return nullptr;
        }

        const bool newGeneration = preview.generation != m_generation;
        if (!newGeneration) {
            for (Slot &slot : m_slots) {
                if (slot.index == preview.slot)
                    return &slot;
            }
        }

        Slot created;
        created.generation = preview.generation;
        created.index = preview.slot;
        created.size = size;

        // Borrowed NT handles: open them on Qt's device and never CloseHandle.
        HRESULT hr = m_device1->OpenSharedResource1(
            static_cast<HANDLE>(preview.texture_handle),
            IID_PPV_ARGS(created.texture.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("OpenSharedResource1 failed (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return nullptr;
        }

        hr = m_device5->OpenSharedFence(static_cast<HANDLE>(preview.fence_handle),
                                        IID_PPV_ARGS(created.fence.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("OpenSharedFence failed (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return nullptr;
        }

        created.qsg = makeRhiTexture(QRhiTexture::BGRA8, created.texture.Get(), size,
                                     window, rhi);
        if (!created.qsg) {
            *error = QStringLiteral("QSGTexture creation from the studio texture failed");
            return nullptr;
        }

        if (newGeneration) {
            // Retire the previous generation's resources for a few frames: the GPU may still be
            // sampling the last submitted frame.
            if (!m_slots.empty()) {
                m_retired.push_back({std::move(m_slots), 0});
                m_slots.clear();
            }
            m_generation = preview.generation;
            qInfo().noquote() << "[studio] generation ->" << preview.generation
                              << size << "BGRA8";
        }

        m_slots.push_back(std::move(created));
        return &m_slots.back();
    }

    void beginFrame(const FerrousSharedPreview &preview, Slot *slot)
    {
        // Safety net: if afterFrameEnd was skipped, finish the previous lease before taking
        // another one.
        if (m_leaseHeld)
            finishFrame();

        m_pendingFence = slot->fence;
        m_pendingFree = preview.free_value;
        m_pendingSignal = preview.signal_value;
        m_pendingGeneration = preview.generation;
        m_pendingSlotIndex = preview.slot;
        m_leaseHeld = true;
        m_waited = false;
        m_slot = preview.slot;

        QSGTexture *old = m_qsg;
        m_qsg = slot->qsg;
        setOwnsTexture(false);
        setTexture(slot->qsg);
        if (old && old != slot->qsg && !qsgIsSlotOwned(old))
            retireQgs(old);
        m_generationPainted = preview.generation;
    }

    void waitFrame()
    {
        if (m_waited || !m_pendingFence)
            return;
        m_waited = true;
        if (!m_context4)
            return;
        const HRESULT hr = m_context4->Wait(m_pendingFence.Get(), m_pendingSignal);
        if (FAILED(hr)) {
            qWarning().noquote() << "[studio] ID3D11DeviceContext4::Wait failed (0x"
                                 << QString::number(quint32(hr), 16) << ")";
            if (m_controller)
                m_controller->noteDeviceError(int(hr));
        }
    }

    void finishFrame()
    {
        if (m_pendingFence) {
            Slot *slot = findSlot(m_pendingGeneration, m_pendingSlotIndex);
            // The engine publishes free_value = signal_value + 1; signalling it after submission
            // tells the producer the slot is reusable. The lastSignalled guard only suppresses a
            // duplicate afterFrameEnd for the same lease.
            if (m_context4 && (!slot || m_pendingFree > slot->lastSignalled)) {
                const HRESULT hr = m_context4->Signal(m_pendingFence.Get(), m_pendingFree);
                if (FAILED(hr) && m_controller)
                    m_controller->noteDeviceError(int(hr));
                if (slot)
                    slot->lastSignalled = m_pendingFree;
                m_context4->Flush();
            }
            m_pendingFence.Reset();
        }
        if (m_leaseHeld) {
            if (m_controller)
                m_controller->release(m_pendingGeneration);
            m_leaseHeld = false;
        }
        m_pendingGeneration = 0;
        m_waited = false;

        for (RetiredGeneration &retired : m_retired)
            ++retired.frames;
        while (!m_retired.empty() && m_retired.front().frames > 8) {
            for (Slot &slot : m_retired.front().entries) {
                if (slot.qsg && m_window && m_window->rhi())
                    delete slot.qsg;
            }
            m_retired.erase(m_retired.begin());
        }
        ageOrphans();
    }

    void releasePending()
    {
        if (m_pendingFence) {
            if (m_context4
                && m_pendingFence->GetCompletedValue() < m_pendingFree) {
                m_context4->Signal(m_pendingFence.Get(), m_pendingFree);
                m_context4->Flush();
            }
            m_pendingFence.Reset();
        }
        if (m_leaseHeld) {
            if (m_controller)
                m_controller->release(m_pendingGeneration);
            m_leaseHeld = false;
        }
        m_pendingGeneration = 0;
        m_waited = false;
    }

    quint64 paintedGeneration() const { return m_generationPainted; }

private:
    struct RetiredQgs
    {
        QSGTexture *texture = nullptr;
        int frames = 0;
    };

    Slot *findSlot(quint64 generation, quint32 index)
    {
        for (Slot &slot : m_slots) {
            if (slot.generation == generation && slot.index == index)
                return &slot;
        }
        for (RetiredGeneration &retired : m_retired) {
            for (Slot &slot : retired.entries) {
                if (slot.generation == generation && slot.index == index)
                    return &slot;
            }
        }
        return nullptr;
    }

    bool qsgIsSlotOwned(QSGTexture *texture) const
    {
        if (!texture)
            return false;
        for (const Slot &slot : m_slots) {
            if (slot.qsg == texture)
                return true;
        }
        for (const RetiredGeneration &retired : m_retired) {
            for (const Slot &slot : retired.entries) {
                if (slot.qsg == texture)
                    return true;
            }
        }
        return false;
    }

    void retireQgs(QSGTexture *texture)
    {
        if (texture)
            m_orphaned.push_back({texture, 0});
    }

    void ageOrphans()
    {
        for (RetiredQgs &orphan : m_orphaned)
            ++orphan.frames;
        while (!m_orphaned.empty() && m_orphaned.front().frames > 8) {
            if (m_orphaned.front().texture && m_window && m_window->rhi())
                delete m_orphaned.front().texture;
            m_orphaned.erase(m_orphaned.begin());
        }
    }

    void clear(bool deleteTextures)
    {
        releasePending();
        if (m_qsg) {
            // Do NOT call setTexture(nullptr): QSGSimpleTextureNode::setTexture asserts a
            // non-null texture.
            if (deleteTextures && !qsgIsSlotOwned(m_qsg))
                delete m_qsg;
            m_qsg = nullptr;
        }
        for (Slot &slot : m_slots) {
            if (slot.qsg && deleteTextures)
                delete slot.qsg;
            slot.qsg = nullptr;
        }
        for (RetiredGeneration &retired : m_retired) {
            for (Slot &slot : retired.entries) {
                if (slot.qsg && deleteTextures)
                    delete slot.qsg;
                slot.qsg = nullptr;
            }
        }
        m_slots.clear();
        m_retired.clear();
        if (deleteTextures) {
            for (RetiredQgs &orphan : m_orphaned) {
                if (orphan.texture)
                    delete orphan.texture;
            }
        }
        m_orphaned.clear();
        m_generation = 0;
        m_generationPainted = 0;
    }

    QPointer<StudioTextureItem> m_owner;
    QQuickWindow *m_window = nullptr;
    StudioBridge *m_controller = nullptr;
    QSGTexture *m_qsg = nullptr;
    quint64 m_generation = 0;
    quint64 m_generationPainted = 0;

    ComPtr<ID3D11Device1> m_device1;
    ComPtr<ID3D11Device5> m_device5;
    ComPtr<ID3D11DeviceContext4> m_context4;
    qint64 m_qtLuid = 0;
    bool m_deviceReady = false;
    qint64 m_lastSuccessMs = 0;

    quint32 m_slot = 0;
    std::vector<Slot> m_slots;
    std::vector<RetiredGeneration> m_retired;
    std::vector<RetiredQgs> m_orphaned;

    quint64 m_pendingSignal = 0;
    quint64 m_pendingFree = 0;
    quint64 m_pendingGeneration = 0;
    quint32 m_pendingSlotIndex = 0;
    ComPtr<ID3D11Fence> m_pendingFence;
    bool m_leaseHeld = false;
    bool m_waited = false;
};

// ---------------------------------------------------------------------------
// StudioTextureItem
// ---------------------------------------------------------------------------

StudioTextureItem::StudioTextureItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);

    m_tick.setInterval(16);
    m_tick.setTimerType(Qt::PreciseTimer);
    connect(&m_tick, &QTimer::timeout, this, &StudioTextureItem::onTick);

    connect(this, &QQuickItem::windowChanged, this, [this](QQuickWindow *) {
        m_connectedRenderSignals.store(false);
        update();
    });
}

StudioTextureItem::~StudioTextureItem()
{
    m_tick.stop();
    // The node is owned by the scene graph and destroyed on the render thread; releaseResources()
    // is the normal deletion point.
}

QObject *StudioTextureItem::controller() const
{
    return m_controller;
}

void StudioTextureItem::setController(QObject *controller)
{
    auto *studio = qobject_cast<StudioBridge *>(controller);
    if (m_controller == studio)
        return;
    if (m_controller)
        disconnect(m_controller, nullptr, this, nullptr);
    m_controller = studio;
    if (m_controller) {
        connect(m_controller, &StudioBridge::statsChanged, this,
                [this] { setHasFrame(m_controller && m_controller->live()); },
                Qt::QueuedConnection);
        // Same construction guard as TextureItem: KDDW reparents the dock in the same event-loop
        // turn, and scheduling a scene-graph sync from inside QML construction races that
        // invalidation.
        StudioBridge *armed = m_controller;
        QMetaObject::invokeMethod(this, [this, armed]() {
            if (m_controller != armed)
                return;
            qInfo().noquote() << "[studio] texture item armed after construction";
            m_tick.start();
            update();
        }, Qt::QueuedConnection);
    } else {
        m_tick.stop();
        setHasFrame(false);
    }
    emit controllerChanged();
}

void StudioTextureItem::onTick()
{
    StudioBridge *controller = m_controller;
    if (!controller)
        return;

    QQuickWindow *w = window();
    const bool visible = w && w->isVisible() && isVisible()
                         && w->visibility() != QWindow::Minimized
                         && w->visibility() != QWindow::Hidden;
    // Demand (pane on screen and the window not minimised) comes from the controller's atomic;
    // the item's own visibility is the same condition one level down (a non-current KDDW tab
    // hides the panel).
    if (!visible || !controller->demandSignal())
        return;

    // The studio pane shares the one preview driver with the program/vertical panes: report
    // liveness only, so two panes cannot present twice per period.
    requestPreviewFrame(this);
}

void StudioTextureItem::setHasFrame(bool hasFrame)
{
    if (m_hasFrame == hasFrame)
        return;
    m_hasFrame = hasFrame;
    emit hasFrameChanged();
}

QSGNode *StudioTextureItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<StudioTextureNode *>(oldNode);
    QQuickWindow *w = window();

    // KDDW reparents the guest item into a floating QQuickWindow when the dock floats. The
    // scene-graph wrapper belongs to the old window's RHI, so it cannot be reused across windows.
    if (node && node->window() != w)
        node = nullptr;

    if (!node) {
        node = new StudioTextureNode(this, w);
        node->setOwnsTexture(false);
        node->setFiltering(QSGTexture::Linear);
    }
    m_node = node;
    node->setController(m_controller);

    if (w && !m_connectedRenderSignals.exchange(true)) {
        // Direct connections: these run on the scene-graph render thread. The shared fence is
        // waited on before Qt records its draws and signalled from afterFrameEnd, after the frame
        // has been submitted.
        connect(w, &QQuickWindow::beforeRendering, this,
                [this, w] {
                    if (m_node && m_node->window() == w)
                        m_node->waitFrame();
                },
                Qt::DirectConnection);
        connect(w, &QQuickWindow::afterFrameEnd, this,
                [this, w] {
                    if (m_node && m_node->window() == w)
                        m_node->finishFrame();
                },
                Qt::DirectConnection);
    }

    node->setRect(QRectF(0.0, 0.0, width(), height()));

    if (!w || width() < 1.0 || height() < 1.0)
        return node;

    StudioBridge *controller = m_controller;
    // A frame that is not live must not sit in the pane as if it were: an empty rect draws
    // nothing, which reveals the notice beneath. The item stays visible (and keeps acquiring), so
    // a stall or a re-opened dock recovers by itself.
    const bool live = controller && controller->showing();
    node->setRect(live ? QRectF(0.0, 0.0, width(), height()) : QRectF());

    if (!controller || !controller->demandSignal())
        return node; // paused: the last frame is kept, but only while live

    EngineBridge *bridge = controller->bridge();
    QRhi *rhi = w->rhi();
    if (!bridge || !rhi || rhi->backend() != QRhi::D3D11
        || !bridge->previewSharedTargetResolved())
        return node;

    QString error;
    if (!node->ensureDevice(w, &error)) {
        static bool warnedDevice = false;
        if (!warnedDevice) {
            warnedDevice = true;
            qWarning().noquote() << "[studio] consumer unavailable:" << error;
        }
        return node;
    }

    FerrousSharedPreview preview{};
    const qint32 code = controller->acquire(&preview);
    if (code != FERROUS_OK) {
        if (code != FERROUS_E_AGAIN)
            controller->noteAcquireFailure(code);
        // Keep the last studio frame through a short stall or a generation change instead of
        // blanking the pane.
        return node;
    }

    if (preview.generation == 0 || preview.texture_handle == nullptr
        || preview.fence_handle == nullptr) {
        controller->release(preview.generation);
        return node;
    }
    if (!node->luidMatches(preview.adapter_luid)) {
        controller->noteLuidMismatch(preview.adapter_luid, node->qtLuid());
        controller->release(preview.generation);
        return node;
    }

    StudioTextureNode::Slot *slot = node->ensureSlot(preview, w, rhi, &error);
    if (!slot) {
        qWarning().noquote() << "[studio] slot import failed:" << error;
        controller->noteAcquireFailure(FERROUS_E_ENGINE);
        controller->release(preview.generation);
        return node;
    }

    node->beginFrame(preview, slot);
    node->noteSuccess();
    controller->noteFrame(preview.serial, int(preview.width), int(preview.height),
                          preview.slot, preview.generation);
    setHasFrame(true);

    static quint64 loggedGeneration = 0;
    if (loggedGeneration != preview.generation) {
        loggedGeneration = preview.generation;
        qInfo().noquote() << "[studio] shared preview frame" << preview.width << "x"
                          << preview.height << "BGRA8 gen" << preview.generation << "slot"
                          << preview.slot << "signal" << preview.signal_value;
    }
    return node;
}

void StudioTextureItem::onNodeDestroyed(StudioTextureNode *node)
{
    if (m_node == node)
        m_node = nullptr;
}

void StudioTextureItem::releaseResources()
{
    if (m_node) {
        m_node->destroyNow();
        delete m_node;
        m_node = nullptr;
    }
}
