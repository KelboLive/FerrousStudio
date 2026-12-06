#include "verticalpreviewcontroller.h"
#include "enginebridge.h"
#include "textureitem.h"

#include "ferrous.h"

#include <QDebug>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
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

// The engine's published target name (docs/PLAN-STUDIO-RENDER.md §5). The
// engine lane must route this exact string to the vertical compositor's
// program canvas; anything else is FERROUS_E_INVALID.
const char *const kTargetName = "vertical";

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
// VerticalPreviewController (GUI thread)
// ---------------------------------------------------------------------------

VerticalPreviewController::VerticalPreviewController(EngineBridge *bridge, QObject *parent)
    : QObject(parent)
    , m_bridge(bridge)
{
    m_fpsClock.start();
    m_pollTimer.setInterval(250);
    connect(&m_pollTimer, &QTimer::timeout, this, &VerticalPreviewController::poll);
    m_pollTimer.start();
    updatePublishState();
}

qint64 VerticalPreviewController::nowMs()
{
    return steadyNowMs();
}

bool VerticalPreviewController::live() const
{
    if (!m_enabled || !m_paneVisible || !m_supported)
        return false;
    if (m_luidMismatch.load(std::memory_order_relaxed))
        return false;
    if (m_deviceError.load(std::memory_order_relaxed) != 0)
        return false;
    if (m_serial.load(std::memory_order_relaxed) == 0)
        return false;
    const qint64 last = m_lastFrameMs.load(std::memory_order_relaxed);
    return last > 0 && (nowMs() - last) < 3000;
}

void VerticalPreviewController::setEnabled(bool enabled)
{
    if (m_enabled == enabled)
        return;
    m_enabled = enabled;
    m_demand.store(enabled && m_paneVisible, std::memory_order_relaxed);

    if (!enabled) {
        withdrawTarget();
        m_supported = false;
        m_unsupported = false;
        m_probeDeferred = false;
        m_fps = 0.0;
        qInfo().noquote() << "[vertical-preview] disabled";
    } else {
        m_unsupported = false;
        m_reasonText.clear();
        qInfo().noquote() << "[vertical-preview] enabled";
    }

    updatePublishState();
    emit enabledChanged();
    emit statsChanged();
    if (enabled)
        poll();
}

void VerticalPreviewController::setPaneVisible(bool visible)
{
    if (m_paneVisible == visible)
        return;
    m_paneVisible = visible;
    m_demand.store(m_enabled && visible, std::memory_order_relaxed);

    // Evidence hook, same as the Preview dock's FERROUS_KEEP_RING: keep the
    // target requested while the dock is hidden so the unheld-ring cost can be
    // measured. Never set in normal use.
    static const bool keepRing = qEnvironmentVariableIsSet("FERROUS_KEEP_RING");
    if (!visible && !keepRing)
        withdrawTarget();
    if (!visible) {
        m_fps = 0.0;
    }

    qInfo().noquote() << "[vertical-preview] dock" << (visible ? "shown" : "hidden")
                      << "| vertical ring" << (m_requested ? "requested" : "withdrawn");
    updatePublishState();
    emit paneVisibleChanged();
    emit statsChanged();
    if (visible)
        poll();
}

void VerticalPreviewController::requestTarget()
{
    if (!m_bridge)
        return;

    // BGRA8 only (RGBA16F is reserved for the HDR canvas). 0x0 are hints: the
    // ring is allocated at the vertical canvas size and acquire_target reports
    // the real size. max_fps/consumers are set by EngineBridge (30 fps, one
    // consumer) so the dock never asks the engine to publish more than it draws.
    const qint32 code = m_bridge->previewSharedEnableTarget(
        QString::fromLatin1(kTargetName), 0, 0, FERROUS_PREVIEW_FORMAT_BGRA8);

    switch (code) {
    case FERROUS_OK:
        if (!m_requested)
            qInfo().noquote() << "[vertical-preview] \"vertical\" shared ring requested (BGRA8)";
        m_requested = true;
        m_supported = true;
        m_unsupported = false;
        m_probeDeferred = false;
        m_requestedAtMs = nowMs();
        m_reasonText.clear();
        return;
    case FERROUS_E_AGAIN:
    case FERROUS_E_BUSY:
        // The engine is still starting or a command owns it: the 250 ms tick
        // retries, nothing is lost.
        m_probeDeferred = true;
        m_reasonText = QStringLiteral("the engine has not published the vertical ring yet (%1)")
                           .arg(codeText(code));
        return;
    case FERROUS_E_UNSUPPORTED:
        m_requested = false;
        m_supported = false;
        m_unsupported = true;
        m_reasonText = QStringLiteral(
            "this engine does not publish a shared vertical canvas yet "
            "(ferrous_preview_shared_enable_target(\"vertical\") -> unsupported (-6))");
        qWarning().noquote() << "[vertical-preview]" << m_reasonText;
        return;
    case FERROUS_E_INVALID:
        m_requested = false;
        m_supported = false;
        m_unsupported = true;
        m_reasonText = QStringLiteral(
            "the engine rejected the \"vertical\" target name (invalid (-1))");
        qWarning().noquote() << "[vertical-preview]" << m_reasonText;
        return;
    default:
        m_requested = false;
        m_supported = false;
        m_unsupported = true;
        m_reasonText = QStringLiteral("ferrous_preview_shared_enable_target(\"vertical\") -> %1")
                           .arg(codeText(code));
        qWarning().noquote() << "[vertical-preview]" << m_reasonText;
        return;
    }
}

void VerticalPreviewController::withdrawTarget()
{
    if (!m_bridge || !m_requested)
        return;
    // A ring a consumer still holds lives until it releases; the last lease is
    // released in VerticalTextureNode's afterFrameEnd, so nothing is torn down
    // underneath a submitted frame.
    const qint32 code = m_bridge->previewSharedDisableTarget(QString::fromLatin1(kTargetName));
    if (code != FERROUS_OK && code != FERROUS_E_NOT_RUNNING)
        qInfo().noquote() << "[vertical-preview] disable_target ->" << codeText(code);
    m_requested = false;
    m_supported = false;
    m_requestedAtMs = 0;
}

void VerticalPreviewController::poll()
{
    if (!m_bridge) {
        m_statusText = QStringLiteral("vertical preview: bridge unavailable");
        return;
    }

    const quint64 engineEpoch = m_bridge->engineEpoch();
    const quint64 gpuEpoch = m_bridge->gpuEpoch();
    // A gpu epoch change is a compositor rebuild (video resize, settings apply,
    // device loss); the baseline sample (previous 0) is not a rebuild.
    const bool gpuRebuild = gpuEpoch != 0 && m_gpuEpoch != 0 && gpuEpoch != m_gpuEpoch;
    m_gpuEpoch = gpuEpoch;
    if (engineEpoch != m_engineEpoch || gpuRebuild) {
        const bool first = m_engineEpoch == 0;
        m_engineEpoch = engineEpoch;
        // A new engine handle starts with no target published, and a compositor
        // rebuild (gpu epoch) retires the generation this item was drawing. Drop
        // the request and let the tick below re-issue it: the acquire path then
        // opens the newest generation by itself (TextureNode keys its slots by
        // generation).
        if (m_requested && !first)
            withdrawTarget();
        m_supported = false;
        m_unsupported = false;
        m_probeDeferred = false;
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
        qInfo().noquote() << "[vertical-preview] engine/gpu epoch ->" << engineEpoch
                          << "/" << gpuEpoch << "(re-requesting the vertical target)";
    }

    if (!m_enabled || !m_paneVisible) {
        updatePublishState();
        emit statsChanged();
        return;
    }

    if (!m_bridge->loaded()) {
        m_supported = false;
        updatePublishState();
        emit statsChanged();
        return;
    }
    if (!m_bridge->ready()) {
        updatePublishState();
        emit statsChanged();
        return;
    }
    if (!m_bridge->previewSharedTargetResolved()) {
        m_supported = false;
        m_unsupported = true;
        m_reasonText = QStringLiteral(
            "this ferrous_ffi.dll has no ferrous_preview_shared_*_target entry points");
        updatePublishState();
        emit statsChanged();
        return;
    }

    // Different adapters cannot share the texture: no re-enable can fix it, so
    // stay on the schematic until the engine is re-probed.
    if (m_luidMismatch.load()) {
        withdrawTarget();
        m_supported = false;
        m_unsupported = true;
        m_reasonText = QStringLiteral("engine and Qt are on different adapters (LUID mismatch: "
                                      "engine %1, Qt %2)")
                           .arg(m_engineLuid.load(), 0, 16)
                           .arg(m_qtLuid.load(), 0, 16);
        updatePublishState();
        emit statsChanged();
        return;
    }

    // A failed acquire (unsupported) means the compositor dropped the ring:
    // re-probe and re-request instead of staying stuck.
    const qint32 acquireCode = m_lastAcquireCode.load();
    if (acquireCode == FERROUS_E_UNSUPPORTED && m_requested) {
        m_requested = false;
        m_supported = false;
        m_lastAcquireCode.store(0, std::memory_order_relaxed);
    }

    if (!m_supported && !m_unsupported) {
        const qint32 supported = m_bridge->previewSharedSupported();
        if (supported == FERROUS_E_AGAIN || supported == FERROUS_E_BUSY) {
            m_probeDeferred = true;
        } else if (supported < 0) {
            m_unsupported = true;
            m_reasonText = QStringLiteral("ferrous_preview_shared_supported -> %1")
                               .arg(codeText(supported));
        }
        // supported == 0 means "not reported yet" (the support record starts
        // empty), so enable_target stays authoritative.
        if (!m_unsupported)
            requestTarget();
    } else if (m_supported && !m_requested) {
        requestTarget();
    }

    // Stall recovery: a requested target that has never delivered (or stalled
    // after a compositor restart) gets disable+enable, which makes the render
    // thread build a fresh generation. Bounded, like the Preview dock.
    if (m_supported && m_requested) {
        const qint64 now = nowMs();
        const qint64 last = m_lastFrameMs.load();
        const qint64 reference = qMax(m_requestedAtMs, last);
        const bool stalled = reference > 0 && (now - reference) > 4000;
        if (stalled && m_reenableAttempts < 2
            && (m_lastReenableMs == 0 || (now - m_lastReenableMs) > 5000)) {
            ++m_reenableAttempts;
            m_lastReenableMs = now;
            m_bridge->previewSharedDisableTarget(QString::fromLatin1(kTargetName));
            m_requested = false;
            qInfo().noquote() << "[vertical-preview] vertical ring stalled; re-requesting (attempt"
                              << m_reenableAttempts << ")";
            requestTarget();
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
        // One line every 5 s while the dock is visible: the publication rate (the engine's seq, so
        // a re-acquired slot does not inflate it), which is what proves the 30 fps ring is live.
        if (m_paneVisible && ++m_logSeconds % 5 == 0) {
            qInfo().noquote() << "[vertical-preview] live" << width() << "x" << height()
                              << QStringLiteral("%1 fps").arg(m_fps, 0, 'f', 1)
                              << "gen" << quint64(m_generation.load())
                              << "frames" << quint64(m_frames.load());
        }
    }
    if (!live()) {
        m_fps = 0.0;
    } else if (m_reenableAttempts > 0) {
        // Frames are arriving again: the stall retry budget is fresh for the next
        // drop instead of being spent for the rest of the session.
        m_reenableAttempts = 0;
    }

    updatePublishState();
    emit statsChanged();
}

// Whether Settings > Video has no vertical canvas. The engine accepts the ring request and simply
// never composes, so without this the dock would look stalled forever on a fresh profile.
bool VerticalPreviewController::verticalCanvasOff()
{
    if (!m_bridge || !m_bridge->ready())
        return false;
    const QJsonDocument doc = QJsonDocument::fromJson(m_bridge->settingsJson().toUtf8());
    if (!doc.isObject())
        return false;
    const QJsonObject settings = doc.object();
    if (!settings.contains(QStringLiteral("video")))
        return false;
    const QJsonValue value =
        settings.value(QStringLiteral("video")).toObject().value(QStringLiteral("vertical"));
    if (value.isNull() || value.isUndefined())
        return true;
    const QJsonArray size = value.toArray();
    return size.size() != 2 || size.at(0).toInt() <= 0 || size.at(1).toInt() <= 0;
}

void VerticalPreviewController::updatePublishState()
{
    QString status;
    QString reason;
    QString liveText;

    if (!m_enabled) {
        status = QStringLiteral("vertical preview disabled");
        reason = QStringLiteral("the vertical preview is disabled");
        liveText = QStringLiteral("SCHEMATIC");
    } else if (!m_paneVisible) {
        status = QStringLiteral("vertical preview paused (dock hidden)");
        reason = QStringLiteral("the dock is off screen, so the vertical ring is withdrawn");
        liveText = QStringLiteral("SCHEMATIC");
    } else if (!m_bridge || !m_bridge->loaded()) {
        status = QStringLiteral("vertical preview: no engine DLL");
        reason = QStringLiteral("the engine library is not loaded");
        liveText = QStringLiteral("SCHEMATIC");
    } else if (!m_bridge->ready()) {
        status = QStringLiteral("vertical preview: engine starting");
        reason = QStringLiteral("waiting for the engine to finish starting");
        liveText = QStringLiteral("SCHEMATIC");
    } else if (m_unsupported) {
        status = QStringLiteral("vertical preview: no live vertical texture");
        reason = m_reasonText.isEmpty()
                     ? QStringLiteral("the engine does not publish a shared vertical canvas")
                     : m_reasonText;
        liveText = QStringLiteral("SCHEMATIC");
    } else if (m_deviceError.load() != 0) {
        status = QStringLiteral("vertical preview: device error 0x%1")
                     .arg(quint32(m_deviceError.load()), 8, 16, QLatin1Char('0'));
        reason = QStringLiteral("a shared-texture device call failed (0x%1); "
                                "the dock stays schematic until the engine recovers")
                     .arg(quint32(m_deviceError.load()), 8, 16, QLatin1Char('0'));
        liveText = QStringLiteral("SCHEMATIC");
    } else if (m_frames.load() == 0) {
        if (m_supported && m_requested) {
            const qint64 now = nowMs();
            if (now - m_canvasCheckMs > 2000) {
                m_canvasCheckMs = now;
                m_canvasOff = verticalCanvasOff();
            }
        } else {
            m_canvasOff = false;
        }
        if (m_canvasOff) {
            status = QStringLiteral("vertical preview: the vertical canvas is off");
            reason = QStringLiteral("turn on Settings > Video > Vertical canvas (9:16) - the engine "
                                    "composes and publishes it only when the canvas exists");
        } else {
            status = QStringLiteral("vertical preview: waiting for the first vertical frame");
            reason = QStringLiteral(
                "the vertical ring is requested; the engine has not published a frame yet");
        }
        liveText = QStringLiteral("SCHEMATIC");
    } else if (!live()) {
        status = QStringLiteral("vertical preview: stalled");
        reason = QStringLiteral("the vertical ring stopped delivering frames");
        liveText = QStringLiteral("SCHEMATIC");
    } else {
        status = QStringLiteral("live vertical canvas · BGRA8 · %1×%2 · %3 fps")
                     .arg(width())
                     .arg(height())
                     .arg(m_fps, 0, 'f', 0);
        liveText = status;
    }

    m_detail = QStringLiteral("supported=%1 requested=%2 frames=%3 serial=%4 gen=%5 "
                              "size=%6x%7 lastAcquire=%8 engineLuid=%9 qtLuid=%10 "
                              "deviceError=%11 demand=%12")
                   .arg(m_supported ? 1 : 0)
                   .arg(m_requested ? 1 : 0)
                   .arg(m_frames.load())
                   .arg(m_serial.load())
                   .arg(m_generation.load())
                   .arg(width())
                   .arg(height())
                   .arg(codeText(m_lastAcquireCode.load()))
                   .arg(m_engineLuid.load(), 0, 16)
                   .arg(m_qtLuid.load(), 0, 16)
                   .arg(quint32(m_deviceError.load()), 8, 16, QLatin1Char('0'))
                   .arg(m_demand.load() ? 1 : 0);

    if (status != m_statusText) {
        m_statusText = status;
        if (live())
            qInfo().noquote() << "[vertical-preview]" << status;
    }
    m_liveText = liveText;
    m_reasonText = reason;
    // The render thread draws only while a frame is live; an empty rect (rather
    // than a hidden item) reveals the schematic without stopping the acquire
    // loop that has to recover a stall.
    m_showing.store(live(), std::memory_order_relaxed);
}

qint32 VerticalPreviewController::acquire(FerrousSharedPreview *out)
{
    if (!m_bridge || !demandSignal()) {
        if (out)
            std::memset(out, 0, sizeof(*out));
        return FERROUS_E_AGAIN;
    }
    return m_bridge->previewSharedAcquireTarget(QString::fromLatin1(kTargetName), out);
}

void VerticalPreviewController::release(quint64 generation)
{
    if (!m_bridge || generation == 0)
        return;
    m_bridge->previewSharedRelease(generation);
}

void VerticalPreviewController::noteFrame(quint64 serial, int width, int height,
                                          quint32 slot, quint64 generation)
{
    const quint64 seen = m_frames.fetch_add(1, std::memory_order_relaxed) + 1;
    m_serial.store(serial, std::memory_order_relaxed);
    m_lastFrameMs.store(nowMs(), std::memory_order_relaxed);
    m_width.store(width, std::memory_order_relaxed);
    m_height.store(height, std::memory_order_relaxed);
    m_generation.store(generation, std::memory_order_relaxed);
    m_lastAcquireCode.store(FERROUS_OK, std::memory_order_relaxed);
    m_deviceError.store(0, std::memory_order_relaxed);
    if (seen == 1) {
        qInfo().noquote() << "[vertical-preview] first frame" << width << "x" << height
                          << "slot" << slot << "generation" << generation;
    }
}

void VerticalPreviewController::noteAcquireFailure(int code)
{
    m_lastAcquireCode.store(code, std::memory_order_relaxed);
}

void VerticalPreviewController::noteLuidMismatch(qint64 engineLuid, qint64 qtLuid)
{
    m_engineLuid.store(engineLuid, std::memory_order_relaxed);
    m_qtLuid.store(qtLuid, std::memory_order_relaxed);
    if (!m_luidMismatch.exchange(true))
        qWarning().noquote() << "[vertical-preview] LUID mismatch: engine"
                             << QString::number(engineLuid, 16) << "Qt"
                             << QString::number(qtLuid, 16)
                             << "- staying on the schematic";
}

void VerticalPreviewController::noteDeviceError(int hresult)
{
    m_deviceError.store(hresult, std::memory_order_relaxed);
    qWarning().noquote() << "[vertical-preview] device error 0x"
                         << QString::number(quint32(hresult), 16)
                         << "- staying on the schematic";
}

// ---------------------------------------------------------------------------
// QSG node: one opened texture + fence + QSGTexture per (generation, slot).
//
// The protocol is TextureItem's engine path verbatim: acquire a slot, wait for
// the shared fence to reach signal_value before Qt samples it, signal
// free_value from afterFrameEnd (after submission) and release the generation.
// ---------------------------------------------------------------------------
class VerticalTextureNode : public QSGSimpleTextureNode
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

    explicit VerticalTextureNode(VerticalTextureItem *owner, QQuickWindow *window)
        : m_owner(owner)
        , m_window(window)
    {
    }

    QQuickWindow *window() const { return m_window; }

    void setController(VerticalPreviewController *controller) { m_controller = controller; }

    ~VerticalTextureNode() override
    {
        if (m_owner)
            m_owner->onNodeDestroyed(this);
        // The RHI may already be gone (releaseResources() did not run): detach
        // without deleting the QSGTexture, but still release the CPU lease so
        // the engine is not held up.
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
    bool fresh(qint64 windowMs = 1500) const
    {
        return m_lastSuccessMs > 0 && (steadyNowMs() - m_lastSuccessMs) < windowMs;
    }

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
        qInfo().noquote() << "[vertical-preview] consumer on Qt adapter LUID"
                          << QString::number(m_qtLuid, 16);
        return true;
    }

    Slot *ensureSlot(const FerrousSharedPreview &preview, QQuickWindow *window, QRhi *rhi,
                     QString *error)
    {
        const QSize size(int(preview.width), int(preview.height));
        if (size.width() <= 0 || size.height() <= 0) {
            *error = QStringLiteral("vertical preview has an empty size");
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
            *error = QStringLiteral("QSGTexture creation from the vertical texture failed");
            return nullptr;
        }

        if (newGeneration) {
            // Retire the previous generation's resources for a few frames: the
            // GPU may still be sampling the last submitted frame.
            if (!m_slots.empty()) {
                m_retired.push_back({std::move(m_slots), 0});
                m_slots.clear();
            }
            m_generation = preview.generation;
            qInfo().noquote() << "[vertical-preview] generation ->" << preview.generation
                              << size << "BGRA8";
        }

        m_slots.push_back(std::move(created));
        return &m_slots.back();
    }

    void beginFrame(const FerrousSharedPreview &preview, Slot *slot)
    {
        // Safety net: if afterFrameEnd was skipped, finish the previous lease
        // before taking another one.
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
        m_path = QStringLiteral("createFrom(BGRA8)");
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
            qWarning().noquote() << "[vertical-preview] ID3D11DeviceContext4::Wait failed (0x"
                                 << QString::number(quint32(hr), 16) << ")";
            if (m_controller)
                m_controller->noteDeviceError(int(hr));
        }
    }

    void finishFrame()
    {
        if (m_pendingFence) {
            Slot *slot = findSlot(m_pendingGeneration, m_pendingSlotIndex);
            // The engine publishes free_value = signal_value + 1; signalling it
            // after submission tells the producer the slot is reusable. The
            // lastSignalled guard only suppresses a duplicate afterFrameEnd for
            // the same lease.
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
    QString path() const { return m_path; }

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
            // Do NOT call setTexture(nullptr): QSGSimpleTextureNode::setTexture
            // asserts a non-null texture.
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

    QPointer<VerticalTextureItem> m_owner;
    QQuickWindow *m_window = nullptr;
    VerticalPreviewController *m_controller = nullptr;
    QSGTexture *m_qsg = nullptr;
    QString m_path;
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
// VerticalTextureItem
// ---------------------------------------------------------------------------

VerticalTextureItem::VerticalTextureItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);

    m_tick.setInterval(16);
    m_tick.setTimerType(Qt::PreciseTimer);
    connect(&m_tick, &QTimer::timeout, this, &VerticalTextureItem::onTick);

    connect(this, &QQuickItem::windowChanged, this, [this](QQuickWindow *window) {
        qInfo().noquote() << "[vertical-preview] item windowChanged to"
                          << (window ? window->title() : QStringLiteral("<null>"));
        m_connectedRenderSignals.store(false);
        update();
    });
}

VerticalTextureItem::~VerticalTextureItem()
{
    m_tick.stop();
    // The node is owned by the scene graph and destroyed on the render thread;
    // releaseResources() is the normal deletion point.
}

QObject *VerticalTextureItem::controller() const
{
    return m_controller;
}

void VerticalTextureItem::setController(QObject *controller)
{
    auto *vertical = qobject_cast<VerticalPreviewController *>(controller);
    if (m_controller == vertical)
        return;
    if (m_controller)
        disconnect(m_controller, nullptr, this, nullptr);
    m_controller = vertical;
    if (m_controller) {
        connect(m_controller, &VerticalPreviewController::statsChanged, this,
                [this] { setHasFrame(m_controller && m_controller->serial() > 0
                                     && m_controller->live()); },
                Qt::QueuedConnection);
        // Same construction guard as TextureItem: KDDW reparents the dock in the
        // same event-loop turn, and scheduling a scene-graph sync from inside QML
        // construction races that invalidation.
        VerticalPreviewController *armed = m_controller;
        QMetaObject::invokeMethod(this, [this, armed]() {
            if (m_controller != armed)
                return;
            qInfo().noquote() << "[vertical-preview] texture item armed after construction";
            m_tick.start();
            update();
        }, Qt::QueuedConnection);
    } else {
        m_tick.stop();
        setHasFrame(false);
    }
    emit controllerChanged();
}

void VerticalTextureItem::onTick()
{
    VerticalPreviewController *controller = m_controller;
    if (!controller)
        return;

    QQuickWindow *w = window();
    const bool visible = w && w->isVisible() && isVisible()
                         && w->visibility() != QWindow::Minimized
                         && w->visibility() != QWindow::Hidden;
    // Demand (dock on screen and the window not minimised) comes from the
    // controller's atomic; the item's own visibility is the same condition one
    // level down (a non-current KDDW tab hides the panel).
    if (!visible || !controller->demandSignal())
        return;

    // The vertical pane shares the one preview driver with the program pane. Report liveness
    // only: the driver dirties every live item and requests one window frame per 16 ms, so two
    // panes cannot present twice per period (or at the display refresh).
    requestPreviewFrame(this);
}

void VerticalTextureItem::setHasFrame(bool hasFrame)
{
    if (m_hasFrame == hasFrame)
        return;
    m_hasFrame = hasFrame;
    emit hasFrameChanged();
}

QSGNode *VerticalTextureItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<VerticalTextureNode *>(oldNode);
    QQuickWindow *w = window();

    // KDDW reparents the guest item into a floating QQuickWindow when the dock
    // floats. The scene-graph wrapper belongs to the old window's RHI, so it
    // cannot be reused across windows.
    if (node && node->window() != w) {
        qInfo().noquote() << "[vertical-preview] preview window changed; recreating QSG wrapper";
        node = nullptr;
    }

    if (!node) {
        node = new VerticalTextureNode(this, w);
        node->setOwnsTexture(false);
        node->setFiltering(QSGTexture::Linear);
    }
    m_node = node;
    node->setController(m_controller);

    if (w && !m_connectedRenderSignals.exchange(true)) {
        // Direct connections: these run on the scene-graph render thread. The
        // shared fence is waited on before Qt records its draws and signalled
        // from afterFrameEnd, after the frame has been submitted.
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
        qInfo() << "[vertical-preview] connected beforeRendering/afterFrameEnd hooks";
    }

    node->setRect(QRectF(0.0, 0.0, width(), height()));

    if (!w || width() < 1.0 || height() < 1.0)
        return node;

    VerticalPreviewController *controller = m_controller;
    // A frame that is not live must not sit under the placement boxes as if it
    // were: an empty rect draws nothing, which reveals the schematic beneath.
    // The item itself stays visible (and keeps acquiring), so a stall or a
    // re-opened dock recovers by itself instead of needing a repaint it would
    // never get while hidden.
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
            qWarning().noquote() << "[vertical-preview] consumer unavailable:" << error;
        }
        return node;
    }

    FerrousSharedPreview preview{};
    const qint32 code = controller->acquire(&preview);
    if (code != FERROUS_OK) {
        if (code != FERROUS_E_AGAIN)
            controller->noteAcquireFailure(code);
        // Keep the last vertical frame through a short stall or a generation
        // change instead of blanking the dock.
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

    VerticalTextureNode::Slot *slot = node->ensureSlot(preview, w, rhi, &error);
    if (!slot) {
        qWarning().noquote() << "[vertical-preview] slot import failed:" << error;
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
        qInfo().noquote() << "[vertical-preview] shared frame" << preview.width << "x"
                          << preview.height << "BGRA8 gen" << preview.generation << "slot"
                          << preview.slot << "signal" << preview.signal_value << "qtTexture"
                          << static_cast<const void *>(node->texture());
    }
    return node;
}

void VerticalTextureItem::onNodeDestroyed(VerticalTextureNode *node)
{
    if (m_node == node)
        m_node = nullptr;
}

void VerticalTextureItem::releaseResources()
{
    qInfo() << "[vertical-preview] releaseResources called";
    if (m_node) {
        m_node->destroyNow();
        delete m_node;
        m_node = nullptr;
    }
}
