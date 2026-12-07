#include "textureitem.h"
#include "enginebridge.h"
#include "enginepreviewsource.h"
#include "videoproducer.h"

#include <QDebug>
#include <QElapsedTimer>
#include <QHash>
#include <QMutexLocker>
#include <QQuickWindow>
#include <QSet>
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

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <utility>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {
// One redraw timer for every preview item in the process. A per-item `update()` + `window->update()`
// meant several items fired at different phases and the window presented two to four times per
// 16 ms period (measured 155-199 fps while the engine ran at 60). This collects every live item
// into one tick: it dirties them all and requests the window frame once, in the same callback.
//
// The tick stays at 16 ms, because it is also the polling period of every pane; what it does per
// item is paced by that item's interval. An item whose ring publishes at 30 fps is only dirtied
// every ~29 ms, so the window is not asked for a frame that would show an unchanged picture - while
// a pane whose ring has nothing to show keeps its ~4 Hz heartbeat and is dirtied on it
// (docs/wip/perf/AUDIT-PREVIEW.md C2).
class PreviewFrameDriver : public QObject
{
public:
    PreviewFrameDriver()
    {
        m_timer.setInterval(16); // ~62.5/s, the nearest whole-millisecond cadence to 60
        m_timer.setTimerType(Qt::PreciseTimer);
        connect(&m_timer, &QTimer::timeout, this, [this] {
            const qint64 now = m_clock.elapsed();
            for (auto it = m_items.begin(); it != m_items.end();) {
                PreviewRequest &req = it.value();
                if (!req.window || now - req.lastReport > 250) {
                    it = m_items.erase(it);
                    continue;
                }
                if (now >= req.nextDue) {
                    it.key()->update();
                    req.nextDue = now + req.intervalMs;
                }
                ++it;
            }
            if (m_items.isEmpty())
                m_timer.stop();
        });
        m_clock.start();
    }

    // Reports that the item is live and wants a frame every `intervalMs` (0 = every tick). The item
    // reports on every one of its own 16 ms ticks, so a request that has not been served yet is
    // never withdrawn - the driver is what decides when it is served.
    void request(QQuickItem *item, int intervalMs)
    {
        QQuickWindow *w = item->window();
        if (!w)
            return;
        if (!m_watched.contains(item)) {
            // A destroyed item/window inside the 250 ms window must not be dereferenced. Watched
            // once per item (not once per request) so an idle item that withdraws and comes back
            // does not accumulate connections.
            m_watched.insert(item);
            connect(item, &QObject::destroyed, this, [this, item] {
                m_watched.remove(item);
                m_items.remove(item);
            });
        }
        const qint64 now = m_clock.elapsed();
        auto existing = m_items.find(item);
        if (existing == m_items.end()) {
            // First report: due at once, so a pane that opens presents immediately.
            m_items.insert(item, PreviewRequest{w, now, now, std::max(0, intervalMs)});
            if (!m_timer.isActive())
                m_timer.start();
            return;
        }
        existing->window = w;
        existing->lastReport = now;
        existing->intervalMs = std::max(0, intervalMs);
        // A pane whose ring started delivering asks for a faster cadence: pull the next frame in so
        // a recovery is not served an idle heartbeat later.
        existing->nextDue = std::min(existing->nextDue, now + existing->intervalMs);
    }

    // The item has nothing to draw (hidden, minimised, no producer): stop dirtying it until it
    // reports again.
    void cancel(QQuickItem *item)
    {
        m_items.remove(item);
        if (m_items.isEmpty())
            m_timer.stop();
    }

private:
    struct PreviewRequest
    {
        QQuickWindow *window = nullptr;
        qint64 lastReport = 0;
        qint64 nextDue = 0;
        int intervalMs = 0;
    };
    QHash<QQuickItem *, PreviewRequest> m_items;
    QSet<QQuickItem *> m_watched;
    QElapsedTimer m_clock;
    QTimer m_timer;
};

PreviewFrameDriver &previewDriver()
{
    // Intentionally not destroyed: a static QObject would outlive QCoreApplication and warn.
    static PreviewFrameDriver *driver = new PreviewFrameDriver;
    return *driver;
}
} // namespace

void requestPreviewFrame(QQuickItem *item, int intervalMs)
{
    if (item)
        previewDriver().request(item, intervalMs);
}

void cancelPreviewFrame(QQuickItem *item)
{
    if (item)
        previewDriver().cancel(item);
}

int programRingFps()
{
    // What EngineBridge sets as the program ring's max_fps: 0 means "every composited frame", i.e.
    // the program rate, so the pre-measurement fallback is 60. Honours the measurement hook so a
    // pane paced from it follows a 30 fps measurement run.
    static const int fps = [] {
        bool ok = false;
        const int parsed = qEnvironmentVariableIntValue("FERROUS_PREVIEW_RING_FPS", &ok);
        if (ok && parsed >= 1 && parsed <= 240)
            return parsed;
        return 60;
    }();
    return fps;
}

int previewRingGapMs(int fps)
{
    return std::max(8, 1000 / std::max(1, fps) - 4);
}

int previewRingCadenceFps(double measuredFps, int configuredFps)
{
    // Round, not floor: 29.97 fps must stay a 30 fps cadence. Clamped to the range the ring config
    // accepts so a burst cannot turn the pane into a spin.
    const int measured = int(measuredFps + 0.5);
    if (measured < 1)
        return configuredFps;
    return std::clamp(measured, 1, 240);
}

namespace {
// The claim runs with the gate locked; the public wrapper below takes the lock.
PreviewLeaseClaim claimPreviewLeaseLocked(PreviewLease *lease)
{
    PreviewLeaseClaim claim;
    if (!lease || lease->token == 0)
        return claim;
    claim.generation = lease->generation;
    claim.sinceMs = lease->sinceMs;
    claim.fenceHandle = lease->fenceHandle;
    claim.freeValue = lease->freeValue;
    claim.consumerIndex = lease->consumerIndex;
    claim.adapterLuid = lease->adapterLuid;
    claim.paintsAtAcquire = lease->paintsAtAcquire;
    claim.fromAfterFrameEnd = lease->fromAfterFrameEnd;
    lease->token = 0;
    lease->generation = 0;
    lease->sinceMs = 0;
    lease->fenceHandle = 0;
    lease->freeValue = 0;
    lease->consumerIndex = 0;
    lease->adapterLuid = 0;
    lease->paintsAtAcquire = 0;
    lease->fromAfterFrameEnd = false;
    return claim;
}
} // namespace

PreviewLeaseClaim claimPreviewLease(PreviewLease *lease)
{
    if (!lease)
        return {};
    QMutexLocker lock(&lease->mutex);
    return claimPreviewLeaseLocked(lease);
}

namespace {

QSGTexture *makeRhiTexture(QRhiTexture::Format format, ID3D11Texture2D *native,
                           const QSize &size, QQuickWindow *window, QRhi *rhi)
{
    QRhiTexture *rhiTexture = rhi->newTexture(format, size, 1, {});
    if (!rhiTexture) {
        return nullptr;
    }

    // Native ownership is not taken by QRhiTexture::createFrom(). The caller
    // keeps the opened ID3D11Texture2D alive in the slot/native member.
    if (!rhiTexture->createFrom(
            {reinterpret_cast<quint64>(native), 0})) {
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

qint64 luidValue(const LUID &luid)
{
    return (qint64(luid.HighPart) << 32) | qint64(luid.LowPart);
}

qint64 steadyNowMs()
{
    using namespace std::chrono;
    return duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count();
}

// Raises a shared-preview slot's free value from the GUI thread. The item tick is the only caller:
// when a prefetched lease is abandoned nothing will present the frame that was supposed to sample
// the slot, so someone has to raise the fence or the engine's producer stages a GPU wait on that
// slot that never completes - and the frame carrying the wait, plus every frame queued behind it,
// never finishes (the GPU-reset verify wedge: the engine's publish stopped and the pane's D3D11
// Wait never completed).
//
// The ring's fences are D3D12 fences exported as NT handles. Any device on the producing adapter can
// open one (ID3D11Device5::OpenSharedFence) and raise it (ID3D11DeviceContext4::Signal + Flush), so
// the tick does not need the render thread's device. This device is created on first use and kept:
// the path only runs when a lease is abandoned, and creating a device per event would cost more
// than the idle handle. It never touches the render thread's device or context.
class PreviewFenceSignaller
{
public:
    bool signal(quintptr fenceHandle, quint64 value, qint64 adapterLuid, QString *error);

private:
    bool ensureDevice(qint64 adapterLuid, QString *error);

    ComPtr<ID3D11Device> m_device;
    ComPtr<ID3D11Device5> m_device5;
    ComPtr<ID3D11DeviceContext4> m_context;
    qint64 m_luid = 0;
};

bool PreviewFenceSignaller::ensureDevice(qint64 adapterLuid, QString *error)
{
    if (m_context && m_device5 && m_luid == adapterLuid)
        return true;
    m_context.Reset();
    m_device5.Reset();
    m_device.Reset();
    m_luid = 0;

    // Find the adapter the fence was created on. Signalling on another adapter would not reach the
    // engine's device (and OpenSharedFence would refuse the handle).
    ComPtr<IDXGIFactory1> factory;
    HRESULT hr = CreateDXGIFactory1(IID_PPV_ARGS(factory.GetAddressOf()));
    if (FAILED(hr)) {
        *error = QStringLiteral("CreateDXGIFactory1 failed (0x%1)")
                     .arg(quint32(hr), 8, 16, QLatin1Char('0'));
        return false;
    }
    ComPtr<IDXGIAdapter1> adapter;
    for (UINT index = 0;; ++index) {
        ComPtr<IDXGIAdapter1> candidate;
        if (factory->EnumAdapters1(index, candidate.GetAddressOf()) == DXGI_ERROR_NOT_FOUND)
            break;
        DXGI_ADAPTER_DESC1 desc{};
        if (candidate && SUCCEEDED(candidate->GetDesc1(&desc))
            && luidValue(desc.AdapterLuid) == adapterLuid) {
            adapter = candidate;
            break;
        }
    }
    if (!adapter) {
        *error = QStringLiteral("no adapter with LUID %1").arg(adapterLuid, 0, 16);
        return false;
    }

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    // D3D_DRIVER_TYPE_UNKNOWN is required when the adapter is given explicitly.
    hr = D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, 0, nullptr, 0,
                           D3D11_SDK_VERSION, device.GetAddressOf(), nullptr,
                           context.GetAddressOf());
    if (FAILED(hr) || !device || !context) {
        *error = QStringLiteral("D3D11CreateDevice failed (0x%1)")
                     .arg(quint32(hr), 8, 16, QLatin1Char('0'));
        return false;
    }
    ComPtr<ID3D11Device5> device5;
    hr = device.As(&device5);
    if (FAILED(hr)) {
        *error = QStringLiteral("ID3D11Device5 unavailable (0x%1)")
                     .arg(quint32(hr), 8, 16, QLatin1Char('0'));
        return false;
    }
    ComPtr<ID3D11DeviceContext4> context4;
    hr = context.As(&context4);
    if (FAILED(hr)) {
        *error = QStringLiteral("ID3D11DeviceContext4 unavailable (0x%1)")
                     .arg(quint32(hr), 8, 16, QLatin1Char('0'));
        return false;
    }
    m_device = device;
    m_device5 = device5;
    m_context = context4;
    m_luid = adapterLuid;
    return true;
}

bool PreviewFenceSignaller::signal(quintptr fenceHandle, quint64 value, qint64 adapterLuid,
                                   QString *error)
{
    if (fenceHandle == 0 || value == 0) {
        *error = QStringLiteral("the lease has no fence to signal");
        return false;
    }
    if (!ensureDevice(adapterLuid, error))
        return false;
    ComPtr<ID3D11Fence> fence;
    HRESULT hr = m_device5->OpenSharedFence(reinterpret_cast<HANDLE>(fenceHandle),
                                            IID_PPV_ARGS(fence.GetAddressOf()));
    if (FAILED(hr)) {
        *error = QStringLiteral("OpenSharedFence failed (0x%1)")
                     .arg(quint32(hr), 8, 16, QLatin1Char('0'));
        return false;
    }
    hr = m_context->Signal(fence.Get(), value);
    if (FAILED(hr)) {
        *error = QStringLiteral("D3D11 Signal failed (0x%1)")
                     .arg(quint32(hr), 8, 16, QLatin1Char('0'));
        return false;
    }
    // Signal is queued on the immediate context; without the Flush the GPU may not see it until
    // the context is used for something else, which is exactly what never happens after a stall.
    m_context->Flush();
    return true;
}

// GUI thread only, intentionally never destroyed (it outlives QCoreApplication at exit).
PreviewFenceSignaller &previewFenceSignaller()
{
    static PreviewFenceSignaller *signaller = new PreviewFenceSignaller;
    return *signaller;
}

} // namespace

bool signalPreviewFenceFree(quintptr fenceHandle, quint64 freeValue, qint64 adapterLuid,
                            QString *error)
{
    return previewFenceSignaller().signal(fenceHandle, freeValue, adapterLuid, error);
}

// ---------------------------------------------------------------------------
// QSG node: owns the QSGTexture wrapper and the opened native resources.
//
// Two producer kinds share this node:
//   * Local: a VideoProducer texture with a DXGI keyed mutex (spike protocol).
//   * Engine: the ferrous-ffi shared D3D12 ring. Handles are borrowed, the
//     fence is waited on before sampling and signalled after the frame is
//     submitted. One opened texture/fence/QSGTexture is cached per
//     (generation, ring slot, consumer).
// ---------------------------------------------------------------------------
class TextureNode : public QSGSimpleTextureNode
{
public:
    enum class Kind {
        None,
        Local,
        Engine,
    };

    struct EngineSlot
    {
        quint64 generation = 0;
        quint32 index = 0;
        // The engine hands each concurrent lessor its own fence on the same
        // slot, so the cache is keyed by (generation, slot, consumer): at two
        // consumers the same slot index carries two different fences.
        quint32 consumer = 0;
        QSize size;
        ComPtr<ID3D11Texture2D> texture;
        ComPtr<ID3D11Fence> fence;
        QSGTexture *qsg = nullptr;
        quint64 lastSignalled = 0;
    };

    struct RetiredEngine
    {
        std::vector<EngineSlot> resources;
        int frames = 0;
    };

    explicit TextureNode(TextureItem *owner, QQuickWindow *window)
        : m_owner(owner)
        , m_window(window)
        , m_leaseGate(owner ? owner->leaseGate() : nullptr)
    {
    }

    QQuickWindow *window() const { return m_window; }
    Kind kind() const { return m_kind; }
    QObject *producerToken() const { return m_producerToken; }
    void setProducerToken(QObject *token) { m_producerToken = token; }
    void setEngineContext(EnginePreviewSource *source, EngineBridge *bridge)
    {
        m_engineSource = source;
        m_bridge = bridge;
    }

    ~TextureNode() override
    {
        qInfo().noquote() << "[texture] ~TextureNode qsg="
                          << static_cast<const void *>(m_qsg)
                          << "native=" << m_native.Get();
        if (m_owner) {
            m_owner->onNodeDestroyed(this);
        } else {
            // The item is gone, so its gate is gone with it: nothing left to claim against.
            m_leaseGate = nullptr;
        }
        // If releaseResources()/sceneGraphInvalidated() did not run, the RHI
        // may already be gone. Detach without deleting the QSGTexture (leak at
        // process exit) instead of calling into a destroyed QRhi. The CPU
        // generation lease is still released so the engine is not held up.
        clear(false);
        qInfo() << "[texture] ~TextureNode done";
    }

    void destroyNow()
    {
        qInfo() << "[texture] TextureNode::destroyNow";
        clear(true);
    }

    // Drop all per-producer resources in place. Used when the item switches
    // between the engine ring and the local gradient without a new window.
    // QSGTexture wrappers are retired for a few frames instead of deleted:
    // QSGSimpleTextureNode keeps its texture pointer and Qt may still sample
    // the previous frame when the new producer has no frame yet.
    void reset()
    {
        releasePendingLease();
        if (m_qsg && !qsgIsEngineOwned(m_qsg))
            retireQgs(m_qsg);
        m_qsg = nullptr;
        for (EngineSlot &slot : m_engineSlots)
            retireQgs(slot.qsg);
        for (RetiredEngine &retired : m_engineRetired) {
            for (EngineSlot &slot : retired.resources)
                retireQgs(slot.qsg);
        }
        m_engineSlots.clear();
        m_engineRetired.clear();
        m_engineGeneration = 0;
        m_mutex.Reset();
        m_native.Reset();
        m_retired.clear();
        m_acquired = false;
        m_kind = Kind::None;
        // No texture is bound any more, so nothing on screen can be a ring frame.
        m_engineLastSuccessMs = 0;
        m_producerToken = nullptr;
    }

    quint64 generation() const { return m_generation; }
    QString path() const { return m_path; }
    bool engineFresh(qint64 windowMs = 1500) const
    {
        return m_engineLastSuccessMs > 0
            && (steadyNowMs() - m_engineLastSuccessMs) < windowMs;
    }
    void noteEngineFrame() { m_engineLastSuccessMs = steadyNowMs(); }
    quint64 localSerial() const { return m_localSerial; }
    // A prefetched frame is bound and its lease must still be signalled free at the next
    // afterFrameEnd. The item uses this to close the lease before it drops the wrapper.
    bool leaseHeld() const { return m_engineLeaseHeld; }

    // --------------------------------------------------------------- local

    bool adoptLocal(ComPtr<ID3D11Texture2D> native,
                    const VideoProducer::SharedFrame &frame,
                    QQuickWindow *window, QRhi *rhi, QString *error)
    {
        ComPtr<IDXGIKeyedMutex> mutex;
        HRESULT hr = native.As(&mutex);
        if (FAILED(hr)) {
            *error = QStringLiteral("IDXGIKeyedMutex on opened texture failed");
            return false;
        }

        const QSize size(frame.width, frame.height);
        QSGTexture *next = nullptr;
        QString path;

        if (frame.format == VideoProducer::Format::Rgba8) {
            // The QNativeInterface path is the simplest one, but in Qt 6.8 it
            // hard-codes the QRhi format to RGBA8 (nativeFormat == 0 in
            // QQuickWindowPrivate::createTextureFromNativeTexture), so it can
            // only be used for an R8G8B8A8 shared texture.
            next = QNativeInterface::QSGD3D11Texture::fromNative(
                native.Get(), window, size, QQuickWindow::TextureIsOpaque);
            path = QStringLiteral("fromNative(RGBA8)");
            if (!next) {
                next = makeRhiTexture(QRhiTexture::RGBA8, native.Get(), size,
                                      window, rhi);
                path = QStringLiteral("createFrom(RGBA8) fallback");
            }
        } else if (frame.format == VideoProducer::Format::Bgra8) {
            next = makeRhiTexture(QRhiTexture::BGRA8, native.Get(), size, window,
                                  rhi);
            path = QStringLiteral("createFrom(BGRA8)");
        } else {
            next = makeRhiTexture(QRhiTexture::RGBA16F, native.Get(), size, window,
                                  rhi);
            path = QStringLiteral("createFrom(RGBA16F)");
        }

        if (!next) {
            *error = QStringLiteral("QSGTexture creation failed");
            return false;
        }

        QSGTexture *old = m_qsg;
        m_qsg = next;
        setOwnsTexture(false);
        if (texture() != next) setTexture(next);
        if (old && old != next && !qsgIsEngineOwned(old))
            delete old;

        // Keep the previous native texture and its keyed mutex alive. Qt does
        // not own them, and the GPU may still be sampling the old texture.
        if (m_native) {
            m_retired.push_back({m_native, m_mutex});
        }
        m_native = native;
        m_mutex = mutex;
        m_generation = frame.generation;
        m_localSerial = frame.generation;
        m_path = path;
        m_acquired = false;
        m_kind = Kind::Local;
        return true;
    }

    void acquireForRender()
    {
        if (m_kind != Kind::Local || !m_mutex) {
            return;
        }
        if (m_acquired) {
            // Fallback: afterFrameEnd was not emitted for the previous frame.
            // Give the producer its key back before taking a new snapshot.
            m_mutex->ReleaseSync(0);
            m_acquired = false;
        }
        // The producer publishes at 60 Hz and holds key 0 for well under a
        // millisecond. Do not block the scene graph for a long time: a window
        // resize or a paused producer must not freeze the UI. One frame of
        // possible tearing is preferable to a one-second stall; the engine
        // path uses a shared fence instead.
        const HRESULT hr = m_mutex->AcquireSync(1, 16);
        if (hr == S_OK || hr == static_cast<HRESULT>(WAIT_ABANDONED)) {
            m_acquired = true;
        } else if ((++m_acquireTimeouts % 120) == 1) {
            qWarning().noquote()
                << "[texture] consumer AcquireSync(1) timed out; timeouts="
                << m_acquireTimeouts.load();
        }
    }

    void releaseAfterFrame()
    {
        if (m_kind != Kind::Local)
            return;
        if (m_mutex && m_acquired) {
            m_mutex->ReleaseSync(0);
            m_acquired = false;
        }
    }

    // -------------------------------------------------------------- engine

    bool ensureEngineDevice(QQuickWindow *window, QString *error)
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
        qInfo().noquote() << "[texture] engine consumer on Qt adapter LUID"
                          << QString::number(m_qtLuid, 16);
        return true;
    }

    qint64 qtLuid() const { return m_qtLuid; }
    bool luidMatches(qint64 engineLuid) const { return engineLuid == m_qtLuid; }

    EngineSlot *ensureEngineSlot(const FerrousSharedPreview &preview,
                                 QQuickWindow *window, QRhi *rhi, QString *error)
    {
        const QSize size(int(preview.width), int(preview.height));
        if (size.width() <= 0 || size.height() <= 0) {
            *error = QStringLiteral("engine preview has an empty size");
            return nullptr;
        }

        const bool newGeneration = preview.generation != m_engineGeneration;
        if (!newGeneration) {
            for (EngineSlot &slot : m_engineSlots) {
                if (slot.index == preview.slot
                    && slot.consumer == preview.consumer_index)
                    return &slot;
            }
        }

        EngineSlot created;
        created.generation = preview.generation;
        created.index = preview.slot;
        created.consumer = preview.consumer_index;
        created.size = size;

        // Borrowed NT handle: open it on Qt's device and never CloseHandle it.
        HRESULT hr = m_device1->OpenSharedResource1(
            static_cast<HANDLE>(preview.texture_handle),
            IID_PPV_ARGS(created.texture.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("OpenSharedResource1 failed (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return nullptr;
        }

        hr = m_device5->OpenSharedFence(
            static_cast<HANDLE>(preview.fence_handle),
            IID_PPV_ARGS(created.fence.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("OpenSharedFence failed (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return nullptr;
        }

        created.qsg = makeRhiTexture(QRhiTexture::BGRA8, created.texture.Get(),
                                     size, window, rhi);
        if (!created.qsg) {
            *error = QStringLiteral("QSGTexture creation from engine texture failed");
            return nullptr;
        }

        if (newGeneration) {
            // Retire the previous generation's opened resources for a few
            // frames: the GPU may still be sampling the last submitted frame.
            if (!m_engineSlots.empty()) {
                m_engineRetired.push_back({std::move(m_engineSlots), 0});
                m_engineSlots.clear();
            }
            m_engineGeneration = preview.generation;
            qInfo().noquote() << "[texture] engine preview generation ->"
                              << preview.generation << size << "BGRA8";
        }

        m_engineSlots.push_back(std::move(created));
        return &m_engineSlots.back();
    }

    void beginEngineFrame(const FerrousSharedPreview &preview, EngineSlot *slot)
    {
        // Safety net: if afterFrameEnd was skipped, finish the previous lease
        // before taking another one.
        if (m_engineLeaseHeld)
            finishEngineFrame();

        m_enginePendingFence = slot->fence;
        m_enginePendingFree = preview.free_value;
        m_enginePendingGeneration = preview.generation;
        m_enginePendingSlotIndex = preview.slot;
        m_enginePendingConsumer = preview.consumer_index;
        m_engineSignal = preview.signal_value;
        m_engineLeaseHeld = true;
        m_engineWaited = false;
        m_engineSlot = preview.slot;

        QSGTexture *old = m_qsg;
        m_qsg = slot->qsg;
        setOwnsTexture(false);
        if (texture() != slot->qsg) setTexture(slot->qsg);
        // Engine wrappers are owned by their slot cache. A local wrapper is
        // retired for a few frames: the GPU may still sample it.
        if (old && old != slot->qsg && !qsgIsEngineOwned(old))
            retireQgs(old);

        m_generation = preview.generation;
        m_path = QStringLiteral("engine createFrom(BGRA8)");
        m_kind = Kind::Engine;
    }

    // Acquire the next published slot and bind its QSGTexture at the *end* of the frame that
    // displayed the previous one, from afterFrameEnd.
    //
    // Why here: `setTexture()` marks this node DirtyMaterial, and on the engine path the bound
    // QSGTexture is a different slot wrapper every frame, so the same-pointer guard can never
    // match. Bound from updatePaintNode (the sync phase) the mark costs a second full-window
    // composite per painted frame (measured 126-129 presents/s for 63 paints). Bound from here the
    // mark lands after this frame's draw state was gathered and before the next sync, so the paint
    // the driver already asked for consumes it.
    //
    // The protocol is unchanged: the lease taken here is waited on with the GPU-side
    // ID3D11DeviceContext4::Wait in beforeRendering (never on the GUI thread), signalled with
    // free_value from the next afterFrameEnd - after the frame that sampled it was submitted - and
    // released with the generation. What changes is its lifetime: it now spans a frame boundary
    // (taken at the end of one frame, sampled by the next), so the ring has to serve this pane two
    // consumers (EngineBridge::kPreviewPaneConsumers) - at one, an acquire that lands while this
    // lease is open (a projector's, or this pane's own next prefetch) answers FERROUS_E_AGAIN.
    // `fromAfterFrameEnd` is where the acquire happened: the end-of-frame prefetch (the lease is
    // sampled by the next present, so a sync that has not run yet proves it unsampled) or the sync
    // itself (the frame that is being synced samples it). The tick's watchdog needs the difference.
    bool acquireEngineFrame(bool fromAfterFrameEnd)
    {
        QQuickWindow *window = m_window;
        EnginePreviewSource *source = m_engineSource;
        if (!window || !source || !source->enabled() || source->luidMismatch())
            return false;
        // One lease at a time: the engine hands out the consumer index from the live lease count
        // (ferrous-engine `acquire_shared_target`), so a second lease taken here would move this
        // item's consumer index under it and its slot cache would key a fence it does not own.
        // The prefetched lease is only closed by finishEngineFrame() or releasePendingLease().
        if (m_engineLeaseHeld)
            return false;

        EngineBridge *bridge = m_bridge;
        QRhi *rhi = window->rhi();
        if (!bridge || !bridge->previewSharedResolved() || !rhi
            || rhi->backend() != QRhi::D3D11) {
            return false;
        }

        QString error;
        if (!ensureEngineDevice(window, &error)) {
            static bool warnedDevice = false;
            if (!warnedDevice) {
                warnedDevice = true;
                qWarning().noquote() << "[texture] engine consumer unavailable:" << error;
            }
            return false;
        }

        FerrousSharedPreview preview{};
        const qint32 code = bridge->previewSharedAcquire(&preview);
        if (code != FERROUS_OK) {
            if (code != FERROUS_E_AGAIN)
                source->noteAcquireFailure(code);
            // No picture this frame: the pane keeps the texture it is already sampling (and the
            // local gradient takes over once the last ring frame is no longer fresh).
            return false;
        }

        if (preview.generation == 0 || preview.texture_handle == nullptr
            || preview.fence_handle == nullptr) {
            bridge->previewSharedRelease(preview.generation);
            return false;
        }
        if (!luidMatches(preview.adapter_luid)) {
            source->noteLuidMismatch(preview.adapter_luid, qtLuid());
            bridge->previewSharedRelease(preview.generation);
            return false;
        }

        EngineSlot *slot = ensureEngineSlot(preview, window, rhi, &error);
        if (!slot) {
            qWarning().noquote() << "[texture] engine slot import failed:" << error;
            source->noteAcquireFailure(FERROUS_E_ENGINE);
            bridge->previewSharedRelease(preview.generation);
            return false;
        }

        beginEngineFrame(preview, slot);
        noteEngineFrame();
        source->noteFrame(preview.serial, int(preview.width), int(preview.height),
                          preview.slot, preview.generation);
        // Opens the item's lease gate in the same step as the lease itself: the tick's watchdog has
        // to see a lease that no present closed, and it must never see one the node has not taken.
        // The fence and the free value travel with it so the tick can finish the release properly
        // when no present ever comes (see onTick and PreviewLease).
        if (m_leaseGate) {
            QMutexLocker lock(&m_leaseGate->mutex);
            m_leaseGate->generation = preview.generation;
            m_leaseGate->sinceMs = steadyNowMs();
            m_leaseGate->fenceHandle = reinterpret_cast<quintptr>(preview.fence_handle);
            m_leaseGate->freeValue = preview.free_value;
            m_leaseGate->consumerIndex = preview.consumer_index;
            m_leaseGate->adapterLuid = preview.adapter_luid;
            m_leaseGate->paintsAtAcquire = m_owner ? m_owner->paintCount() : 0;
            m_leaseGate->fromAfterFrameEnd = fromAfterFrameEnd;
            m_leaseGate->token = ++m_leaseTokenSeed;
        }

        // Per node, not a process-wide static, so a re-created dock logs its own generation.
        if (m_loggedGeneration != preview.generation) {
            m_loggedGeneration = preview.generation;
            qInfo().noquote() << "[texture] engine shared frame" << preview.width << "x"
                              << preview.height << "BGRA8 gen" << preview.generation << "slot"
                              << preview.slot << "consumer" << preview.consumer_index << "/"
                              << preview.consumers << "signal" << preview.signal_value
                              << "qtTexture" << static_cast<const void *>(texture());
        }
        return true;
    }

    void waitEngineFrame()
    {
        if (m_kind != Kind::Engine || m_engineWaited || !m_enginePendingFence)
            return;
        m_engineWaited = true;
        if (!m_context4)
            return;
        const HRESULT hr =
            m_context4->Wait(m_enginePendingFence.Get(), m_engineSignal);
        if (FAILED(hr)) {
            qWarning().noquote()
                << "[texture] ID3D11DeviceContext4::Wait failed (0x"
                << QString::number(quint32(hr), 16) << ")";
            if (m_engineSource)
                m_engineSource->noteDeviceError(int(hr));
        }
    }

    void finishEngineFrame()
    {
        if (m_enginePendingFence) {
            EngineSlot *slot = nullptr;
            for (EngineSlot &candidate : m_engineSlots) {
                if (candidate.generation == m_enginePendingGeneration
                    && candidate.index == m_enginePendingSlotIndex
                    && candidate.consumer == m_enginePendingConsumer) {
                    slot = &candidate;
                    break;
                }
            }
            if (!slot) {
                for (RetiredEngine &retired : m_engineRetired) {
                    for (EngineSlot &candidate : retired.resources) {
                        if (candidate.generation == m_enginePendingGeneration
                            && candidate.index == m_enginePendingSlotIndex
                            && candidate.consumer == m_enginePendingConsumer) {
                            slot = &candidate;
                            break;
                        }
                    }
                }
            }
            // The engine publishes free_value = signal_value + 1, so this
            // Signal moves the slot's fence past the value we waited on and
            // tells the producer the texture is safe to reuse. The
            // lastSignalled guard only suppresses a duplicate afterFrameEnd
            // for the same lease; it is not suppressing a redundant equal-value
            // signal.
            if (m_context4 && (!slot || m_enginePendingFree > slot->lastSignalled)) {
                const HRESULT hr = m_context4->Signal(
                    m_enginePendingFence.Get(), m_enginePendingFree);
                if (FAILED(hr) && m_engineSource)
                    m_engineSource->noteDeviceError(int(hr));
                if (slot)
                    slot->lastSignalled = m_enginePendingFree;
                m_context4->Flush();
            }
            m_enginePendingFence.Reset();
        }
        if (m_engineLeaseHeld) {
            if (m_bridge && claimCpuLease())
                m_bridge->previewSharedRelease(m_enginePendingGeneration);
            m_engineLeaseHeld = false;
        }
        m_enginePendingGeneration = 0;
        m_engineWaited = false;

        for (RetiredEngine &retired : m_engineRetired)
            ++retired.frames;
        while (!m_engineRetired.empty() && m_engineRetired.front().frames > 8) {
            for (EngineSlot &slot : m_engineRetired.front().resources) {
                if (slot.qsg && m_window && m_window->rhi())
                    delete slot.qsg;
            }
            m_engineRetired.erase(m_engineRetired.begin());
        }
        ageOrphans();
    }

    void releasePendingLease()
    {
        if (m_enginePendingFence) {
            if (m_context4
                && m_enginePendingFence->GetCompletedValue() < m_enginePendingFree) {
                m_context4->Signal(m_enginePendingFence.Get(), m_enginePendingFree);
                m_context4->Flush();
            }
            m_enginePendingFence.Reset();
        }
        if (m_engineLeaseHeld) {
            if (m_bridge && claimCpuLease())
                m_bridge->previewSharedRelease(m_enginePendingGeneration);
            m_engineLeaseHeld = false;
        }
        m_enginePendingGeneration = 0;
        m_engineWaited = false;
    }

private:
    // Exactly one side may release a generation lease (the engine's release is generation-scoped,
    // so a second release frees another consumer's lease). Claiming goes through the item's lease
    // gate; whoever loses only signals the fence, which is still exactly once.
    bool claimCpuLease()
    {
        // The item is gone: no watchdog exists to compete with, so this release is the only one.
        if (m_leaseGate == nullptr)
            return true;
        return claimPreviewLease(m_leaseGate).valid();
    }

    struct RetiredQgs
    {
        QSGTexture *texture = nullptr;
        int frames = 0;
    };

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

    bool qsgIsEngineOwned(QSGTexture *texture) const
    {
        if (!texture)
            return false;
        for (const EngineSlot &slot : m_engineSlots) {
            if (slot.qsg == texture)
                return true;
        }
        for (const RetiredEngine &retired : m_engineRetired) {
            for (const EngineSlot &slot : retired.resources) {
                if (slot.qsg == texture)
                    return true;
            }
        }
        return false;
    }

    void clear(bool deleteTexture)
    {
        releasePendingLease();

        if (m_qsg) {
            // Do NOT call setTexture(nullptr): QSGSimpleTextureNode::setTexture
            // asserts a non-null texture and dereferences it.
            qInfo().noquote() << "[texture] node clear: detach QSGTexture"
                              << (deleteTexture ? "(delete)" : "(leak at exit)");
            if (deleteTexture && !qsgIsEngineOwned(m_qsg)) {
                delete m_qsg;
                qInfo() << "[texture] clear: delete QSGTexture done";
            }
            m_qsg = nullptr;
        }
        for (EngineSlot &slot : m_engineSlots) {
            if (slot.qsg && deleteTexture)
                delete slot.qsg;
            slot.qsg = nullptr;
        }
        for (RetiredEngine &retired : m_engineRetired) {
            for (EngineSlot &slot : retired.resources) {
                if (slot.qsg && deleteTexture)
                    delete slot.qsg;
                slot.qsg = nullptr;
            }
        }
        m_engineSlots.clear();
        m_engineRetired.clear();
        if (deleteTexture) {
            for (RetiredQgs &orphan : m_orphaned) {
                if (orphan.texture)
                    delete orphan.texture;
            }
        }
        m_orphaned.clear();
        m_engineGeneration = 0;
        m_mutex.Reset();
        m_native.Reset();
        m_retired.clear();
        m_acquired = false;
        m_kind = Kind::None;
        m_engineLastSuccessMs = 0;
    }

    struct Retired
    {
        ComPtr<ID3D11Texture2D> native;
        ComPtr<IDXGIKeyedMutex> mutex;
    };

    QPointer<TextureItem> m_owner;
    QQuickWindow *m_window = nullptr;
    // The item's lease gate (see claimPreviewLease). Cleared if the item is gone.
    PreviewLease *m_leaseGate = nullptr;
    // Lease serial, so a gate entry can never be confused with a later lease of the same generation
    // (the generation id is stable for the ring's whole life). Render thread only.
    quint64 m_leaseTokenSeed = 0;
    QObject *m_producerToken = nullptr;
    QSGTexture *m_qsg = nullptr;
    ComPtr<ID3D11Texture2D> m_native;
    ComPtr<IDXGIKeyedMutex> m_mutex;
    std::vector<Retired> m_retired;
    quint64 m_generation = 0;
    quint64 m_localSerial = 0;
    QString m_path;
    bool m_acquired = false;
    std::atomic<int> m_acquireTimeouts{0};
    Kind m_kind = Kind::None;

    // Engine ring consumer state (render thread only).
    EnginePreviewSource *m_engineSource = nullptr;
    EngineBridge *m_bridge = nullptr;
    ComPtr<ID3D11Device1> m_device1;
    ComPtr<ID3D11Device5> m_device5;
    ComPtr<ID3D11DeviceContext4> m_context4;
    qint64 m_qtLuid = 0;
    bool m_deviceReady = false;
    std::vector<EngineSlot> m_engineSlots;
    std::vector<RetiredEngine> m_engineRetired;
    std::vector<RetiredQgs> m_orphaned;
    quint64 m_engineGeneration = 0;
    quint64 m_loggedGeneration = 0;
    quint32 m_engineSlot = 0;
    quint64 m_engineSignal = 0;
    ComPtr<ID3D11Fence> m_enginePendingFence;
    quint64 m_enginePendingFree = 0;
    quint64 m_enginePendingGeneration = 0;
    quint32 m_enginePendingSlotIndex = 0;
    quint32 m_enginePendingConsumer = 0;
    bool m_engineLeaseHeld = false;
    bool m_engineWaited = false;
    qint64 m_engineLastSuccessMs = 0;
};

// ---------------------------------------------------------------------------
// QQuickItem
// ---------------------------------------------------------------------------
TextureItem::TextureItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);

    m_tick.setInterval(16);
    m_tick.setTimerType(Qt::PreciseTimer);
    m_mappingClock.start();
    connect(&m_tick, &QTimer::timeout, this, &TextureItem::onTick);

    connect(this, &QQuickItem::windowChanged, this, [this](QQuickWindow *window) {
        qInfo().noquote() << "[texture] item windowChanged to"
                          << (window ? window->title() : QStringLiteral("<null>"));
        m_connectedRenderSignals.store(false);
        // Move the exposure watch with the item: a dock float reparents it into a new window, and
        // that window is the one whose Expose state decides whether the ring stays requested.
        if (m_filteredWindow != nullptr)
            m_filteredWindow->removeEventFilter(this);
        m_filteredWindow = window;
        if (m_filteredWindow != nullptr)
            m_filteredWindow->installEventFilter(this);
        ensureRequestedSize(true);
        // The new wrapper has no texture: arm the end-of-frame prefetch with this paint so the pane
        // recovers from a float/undock in one frame instead of two.
        m_wantFrame.store(true, std::memory_order_relaxed);
        syncActivity();
    });

    // Back on screen (a tab switch returns the pane): paint at once instead of waiting out the
    // cadence or the idle floor. Paint requests only, the fence Wait stays on the render thread.
    connect(this, &QQuickItem::visibleChanged, this, [this] {
        if (!isVisible()) {
            // Off screen: never arm a prefetch that nothing will present (its lease would then wait
            // for the wrapper to come back). A lease already taken is closed by the next present,
            // by the tick's watchdog, or by releaseResources().
            m_wantFrame.store(false, std::memory_order_relaxed);
            cancelPreviewFrame(this);
        }
        syncActivity();
    });

    if (QQuickWindow *window = this->window()) {
        m_filteredWindow = window;
        window->installEventFilter(this);
    }
}

TextureItem::~TextureItem()
{
    qInfo() << "[texture] ~TextureItem";
    m_tick.stop();
    // The node is owned by the scene graph and is destroyed on the render
    // thread. Do not delete it here (wrong thread); releaseResources() is the
    // normal deletion point.
}

QObject *TextureItem::producer() const
{
    return m_producerObject.data();
}

QObject *TextureItem::engineProducer() const
{
    return m_engineSource;
}

void TextureItem::setEngineProducer(QObject *engineProducer)
{
    auto *source = qobject_cast<EnginePreviewSource *>(engineProducer);
    if (m_engineSource == source) {
        return;
    }
    if (m_engineSource) {
        disconnect(m_engineSource, nullptr, this, nullptr);
    }
    m_engineSource = source;
    if (m_engineSource) {
        connect(m_engineSource, &EnginePreviewSource::statsChanged, this,
                &TextureItem::updateMappingText, Qt::QueuedConnection);
        // Follow the shell's exposure signal too: a DWM-cloaked window still reports exposed, so the
        // window's Expose event alone would leave this tick running on a virtual desktop.
        EngineBridge *bridge = m_engineSource->bridge();
        if (m_exposureBridge != bridge) {
            if (m_exposureBridge != nullptr)
                disconnect(m_exposureBridge, &EngineBridge::previewExposureChanged, this, nullptr);
            m_exposureBridge = bridge;
            if (m_exposureBridge != nullptr) {
                connect(m_exposureBridge, &EngineBridge::previewExposureChanged, this,
                        [this] { syncActivity(); });
            }
        }
        // Do not schedule a scene-graph sync from inside QML construction: KDDW re-parents this dock
        // in the same event-loop turn, and updatePaintNode racing that invalidation is where the
        // first-run access violation (0xC0000005 at instruction pointer 0) lived. One turn later the
        // window is settled; the preview is one frame later at worst.
        EnginePreviewSource *armed = m_engineSource;
        QMetaObject::invokeMethod(this, [this, armed]() {
            if (m_engineSource != armed)
                return;
            qInfo().noquote() << "[texture] engine producer armed after construction";
            m_wantFrame.store(true, std::memory_order_relaxed);
            syncActivity();
        }, Qt::QueuedConnection);
    } else if (m_exposureBridge != nullptr) {
        disconnect(m_exposureBridge, &EngineBridge::previewExposureChanged, this, nullptr);
        m_exposureBridge = nullptr;
    }
    qInfo().noquote() << "[texture] engine producer ->"
                      << (m_engineSource ? QStringLiteral("shared D3D12 ring")
                                         : QStringLiteral("none"));
    emit engineProducerChanged();
    updateMappingText();
}

void TextureItem::setProducer(QObject *producer)
{
    if (m_producerObject == producer) {
        return;
    }

    if (m_producer) {
        disconnect(m_producer, nullptr, this, nullptr);
    }

    m_producerObject = producer;
    m_producer = qobject_cast<VideoProducer *>(producer);

    if (m_producer) {
        connect(m_producer, &VideoProducer::infoChanged, this,
                &TextureItem::updateMappingText, Qt::QueuedConnection);
    }

    if (m_producer || m_engineSource) {
        ensureRequestedSize(true);
        m_wantFrame.store(true, std::memory_order_relaxed);
        syncActivity();
    } else {
        // Nothing left to draw. Keep the tick alive while a lease is still open: the tick's
        // watchdog is what releases a lease no present closed, and it stops the tick itself once
        // the gate is clear and no engine release is outstanding (see onTick).
        bool leaseOpen = false;
        {
            QMutexLocker lock(&m_lease.mutex);
            leaseOpen = m_lease.token != 0;
        }
        if (!leaseOpen && m_releasePending == 0)
            m_tick.stop();
        m_wantFrame.store(false, std::memory_order_relaxed);
        cancelPreviewFrame(this);
        setHasFrame(false);
    }

    qInfo().noquote() << "[texture] local producer ->"
                      << (m_producer ? QStringLiteral("gradient") : QStringLiteral("none"));
    emit producerChanged();
    updateMappingText();
}

void TextureItem::geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size()) {
        ensureRequestedSize(true);
        // The node keeps its texture across a resize, so the ring frame has to be re-fetched for
        // the new rect: arm the end-of-frame prefetch with the same paint.
        m_wantFrame.store(true, std::memory_order_relaxed);
        update();
    }
}

void TextureItem::ensureRequestedSize(bool force)
{
    if (!m_producer || !window()) {
        return;
    }
    if (width() < 0.5 || height() < 0.5) {
        return;
    }

    const qreal dpr = window()->effectiveDevicePixelRatio();
    const QSize wanted(qMax(2, int(std::lround(width() * dpr))),
                       qMax(2, int(std::lround(height() * dpr))));
    const bool producerMismatch =
        m_producer->width() != wanted.width() ||
        m_producer->height() != wanted.height();
    const bool changed = force || wanted != m_lastRequested;
    if (changed || producerMismatch) {
        m_lastRequested = wanted;
        m_producer->resize(wanted.width(), wanted.height());
        if (changed) {
            qInfo().noquote() << "[texture] requested producer size" << wanted
                              << "for item" << size() << "DPR" << dpr;
        }
    }
}

bool TextureItem::eventFilter(QObject *watched, QEvent *event)
{
    if (event->type() == QEvent::Expose && watched == window()) {
        // The platform's exposure transition is the only signal that the pane can be drawn again;
        // syncActivity restarts the tick and asks for one frame when it is.
        syncActivity();
    }
    return QQuickItem::eventFilter(watched, event);
}

// The item's own request state (AUDIT-PREVIEW C5). The pane may only ask for window frames while it
// is on screen; the 16 ms tick exists only then, except while the abandoned-lease watchdog still
// has a lease or a deferred release to close. No new timer: the window's Expose event and the item's
// visible/window signals call back in.
void TextureItem::syncActivity()
{
    const bool live = m_producer != nullptr || m_engineSource != nullptr;
    bool leaseOpen = false;
    {
        QMutexLocker lock(&m_lease.mutex);
        leaseOpen = m_lease.token != 0;
    }
    const bool outstanding = leaseOpen || m_releasePending != 0;

    QQuickWindow *w = window();
    // The shell's exposure signal is part of "on screen" beside the item's own window: Qt reports a
    // DWM-cloaked window as exposed, and the main window is what the controller follows.
    const bool shellExposed =
        m_exposureBridge == nullptr || m_exposureBridge->previewExposed();
    const bool onScreen = live && shellExposed && w != nullptr && isVisible() && w->isVisible()
                          && w->visibility() != QWindow::Minimized
                          && w->visibility() != QWindow::Hidden && w->isExposed();

    if (onScreen) {
        m_offScreenSinceMs = 0;
        if (!m_tick.isActive()) {
            m_lastAskMs = 0;
            m_tick.start();
        }
        m_wantFrame.store(true, std::memory_order_relaxed);
        update();
    } else {
        const qint64 now = steadyNowMs();
        if (m_offScreenSinceMs == 0)
            m_offScreenSinceMs = now;
        // Keep the tick for the bounded tail even while hidden: a prefetch the render thread
        // opened just before the window went away can only be closed by this tick's watchdog. A
        // tick that was not running had no frame in flight, so it is not restarted here.
        const bool tailDone =
            !outstanding && (now - m_offScreenSinceMs) > kOffScreenTailMs;
        if (tailDone && m_tick.isActive())
            stopOffScreenTick();
        m_wantFrame.store(false, std::memory_order_relaxed);
        cancelPreviewFrame(this);
    }

    noteSurfaceExposure(w == nullptr || onScreen);
}

void TextureItem::stopOffScreenTick()
{
    m_tick.stop();
    if (!qEnvironmentVariableIsSet("FERROUS_OCCLUSION_LOG")
        && !qEnvironmentVariableIsSet("FERROUS_PERF_LOG"))
        return;
    qInfo().noquote() << "[occlusion] pane tick stopped | window not exposed | ring"
                      << ((m_engineSource && m_engineSource->enabled()) ? "requested"
                                                                        : "withdrawn");
}

void TextureItem::noteSurfaceExposure(bool exposed)
{
    if (exposed == m_lastSurfaceExposed)
        return;
    m_lastSurfaceExposed = exposed;
    if (!qEnvironmentVariableIsSet("FERROUS_OCCLUSION_LOG")
        && !qEnvironmentVariableIsSet("FERROUS_PERF_LOG"))
        return;
    // Transition-only evidence from the item that owns the tick: the `[occlusion]` 1 Hz line in
    // EngineBridge names the rings; this line proves the pane's own driver stopped/restarted.
    qInfo().noquote() << "[occlusion] pane window" << (exposed ? "exposed" : "not exposed")
                      << "| tick" << (m_tick.isActive() ? "running" : "stopped")
                      << "| want" << (m_wantFrame.load(std::memory_order_relaxed) ? 1 : 0)
                      << "| ring"
                      << ((m_engineSource && m_engineSource->enabled()) ? "requested"
                                                                        : "withdrawn");
}

void TextureItem::onTick()
{
    const qint64 now = steadyNowMs();

    // A lease taken over from the render thread during a previous tick whose CPU release ran into
    // the engine mutex deadline. The fence was already raised, so only the engine's lease count is
    // outstanding: retry without waiting.
    if (m_releasePending != 0) {
        EngineBridge *bridge = m_engineSource ? m_engineSource->bridge() : nullptr;
        if (!bridge || bridge->previewSharedReleaseBounded(m_releasePending, 0) != FERROUS_E_BUSY)
            m_releasePending = 0;
    }

    // A prefetched lease must be closed by the afterFrameEnd of the frame that samples it. If no
    // present closed it in a second the wrapper cannot present any more (a hidden pane, a dock
    // float, a minimised window, a stopped render thread), and nothing else will: take it over
    // here. Both halves matter, and the fence is the one that keeps the engine alive - a lease
    // released without its free value leaves the producer staging a GPU wait on that slot forever,
    // and the frame carrying the wait plus every frame behind it never finishes. That is what
    // wedged the GPU-reset verify block (the pane's own D3D11 Wait then never completed either).
    //
    // The signal's safety point: the end-of-frame lease is opened in afterFrameEnd, after the
    // frame that showed the previous picture was submitted and its slot signalled, and the bound
    // texture only enters a draw through the *next* updatePaintNode. So for that lease a paint
    // count that has not moved since the acquire proves no sync has gathered the texture for a
    // draw, and the previous sampling of that slot was already signalled free (that is what let the
    // producer publish this frame into it). A lease opened inside the sync is sampled by the frame
    // that is being synced, so it is never proven by the counter: the node raises the fence from
    // its own afterFrameEnd, and this only steps in after kLeaseSignalDeadlineMs with no present at
    // all (raising a fence twice is harmless - it is monotonic).
    PreviewLeaseClaim stale;
    bool provedUnsampled = false;
    {
        QMutexLocker lock(&m_lease.mutex);
        if (m_lease.token != 0 && m_lease.sinceMs > 0
            && now - m_lease.sinceMs > kLeaseWatchdogMs) {
            provedUnsampled =
                m_lease.fromAfterFrameEnd
                && m_paintCount.load(std::memory_order_acquire) == m_lease.paintsAtAcquire;
            const bool overdue = now - m_lease.sinceMs > kLeaseSignalDeadlineMs;
            if (provedUnsampled || overdue)
                stale = claimPreviewLeaseLocked(&m_lease);
        }
    }
    if (stale.valid()) {
        // Signal before releasing: the generation (and with it the fence handle) is kept alive by
        // this lease, and the producer may only reuse the slot after the signal. Doing it the other
        // way round could signal a fence the ring has already freed.
        QString error;
        if (!previewFenceSignaller().signal(stale.fenceHandle, stale.freeValue, stale.adapterLuid,
                                            &error)) {
            qWarning().noquote() << "[texture] abandoned lease: could not signal the slot free |"
                                 << error << "| gen" << stale.generation << "slot fence value"
                                 << stale.freeValue;
        }
        EngineBridge *bridge = m_engineSource ? m_engineSource->bridge() : nullptr;
        if (bridge) {
            // Bounded: the GUI thread must never wait on the engine's mutex without a deadline. A
            // busy answer is retried on the next tick; the lease is already closed on this side.
            const qint32 code = bridge->previewSharedReleaseBounded(stale.generation, 0);
            if (code == FERROUS_E_BUSY)
                m_releasePending = stale.generation;
        }
        if (now - m_lastLeaseWarnMs > 2000) {
            m_lastLeaseWarnMs = now;
            qWarning().noquote()
                << "[texture] prefetched lease held for" << (now - stale.sinceMs)
                << "ms with no present; released gen" << stale.generation
                << "and signalled the slot free | value" << stale.freeValue << "|"
                << (provedUnsampled ? "no draw referenced the texture"
                                    : "the sampling frame never completed");
        }
    }

    if (!m_producer && !m_engineSource) {
        // Nothing to draw, and (after the watchdog above) nothing leased: this item is done until a
        // producer is set again. setProducer keeps the tick alive while a lease or a release is
        // still outstanding.
        bool leaseOpen = false;
        {
            QMutexLocker lock(&m_lease.mutex);
            leaseOpen = m_lease.token != 0;
        }
        if (!leaseOpen && m_releasePending == 0)
            m_tick.stop();
        return;
    }

    QQuickWindow *w = window();
    // On screen means the pane is visible *and* the window it draws in is exposed. `isExposed()` is
    // Qt's exposure state, not a coverage test: a window fully behind another window still reports
    // exposed on Windows, and nothing here pretends otherwise (docs/wip/perf/AUDIT-PREVIEW.md C5).
    // The shell's signal is required as well; it is the only one that knows about a DWM cloaking.
    const bool shellExposed =
        m_exposureBridge == nullptr || m_exposureBridge->previewExposed();
    const bool visible = shellExposed && w && w->isVisible() && isVisible() &&
                         w->visibility() != QWindow::Minimized &&
                         w->visibility() != QWindow::Hidden &&
                         w->isExposed();
    if (m_producer)
        m_producer->setPaused(!visible);
    if (!visible) {
        // Nothing draws this item, so it must not keep asking for window frames (and must not leave
        // a prefetch armed for a frame nobody will show).
        m_wantFrame.store(false, std::memory_order_relaxed);
        cancelPreviewFrame(this);
        // Stop the 16 ms timer once the bounded off-screen tail is over: an occluded or hidden pane
        // must not tick. The tail exists for a prefetch the render thread opened just before the
        // window went away (only this watchdog can close it); the window's Expose event (and
        // visibleChanged) restart the tick when the pane is back.
        if (m_offScreenSinceMs == 0)
            m_offScreenSinceMs = now;
        bool leaseOpen = false;
        {
            QMutexLocker lock(&m_lease.mutex);
            leaseOpen = m_lease.token != 0;
        }
        if (!leaseOpen && m_releasePending == 0 && now - m_offScreenSinceMs > kOffScreenTailMs)
            stopOffScreenTick();
        if (w != nullptr)
            noteSurfaceExposure(false);
        return;
    }
    m_offScreenSinceMs = 0;
    noteSurfaceExposure(true);

    ensureRequestedSize(false);

    // The driver has to keep this pane live (so a stall or a generation change is still polled for)
    // but it must not be dirtied more often than the ring publishes, or the whole window composites
    // 62.5 times a second for a picture that did not change. The local gradient is the exception:
    // it redraws ONE texture in place under its keyed mutex, so its frameSerial() only moves when
    // the texture is recreated and the paint request is what animates it - never pace that path.
    int intervalMs = 0;
    if (m_engineSource && m_enginePainted.load(std::memory_order_relaxed)) {
        // "Delivering" is the pane's own liveness, refreshed by real acquires: enabled, supported,
        // a frame within 3 s, no LUID mismatch, not in a GPU-reset recovery. While it is false the
        // pane still asks on a 4 Hz floor - the acquire loop is what re-opens a generation, and
        // stopping it permanently would never recover a stalled ring.
        const bool delivering = m_engineSource->active() && !m_engineSource->recovering();
        // Paint at the rate the ring actually publishes (the stats fps is the engine's publish
        // sequence delta, so a 30 fps program ring is not painted at 60 for half a picture's worth
        // of presents). The configured rate is the pre-measurement fallback.
        const int cadence = previewRingCadenceFps(m_engineSource->fps(), programRingFps());
        intervalMs = int(delivering ? std::min<qint64>(previewRingGapMs(cadence),
                                                       kPreviewIdleHeartbeatMs)
                                    : kPreviewIdleHeartbeatMs);
        m_lastIntervalMs = intervalMs;
        m_lastCadenceFps = cadence;
        m_lastDelivering = delivering;
    }

    // Asks are the frames this pane asked the driver for: counted on the item's own clock so the
    // self-check compares them with the paints they produced, not with the driver's 16 ms period.
    if (intervalMs <= 0 || now - m_lastAskMs >= intervalMs) {
        m_lastAskMs = now;
        ++m_asksSinceLog;
    }
    m_wantFrame.store(true, std::memory_order_relaxed);
    requestPreviewFrame(this, intervalMs);

    // 1 Hz is plenty for a diagnostic overlay; refreshing it every tick made the text itself a
    // second reason to repaint.
    if (!m_mappingClock.isValid() || m_mappingClock.elapsed() >= 1000) {
        m_mappingClock.restart();
        updateMappingText();
    }

    reportCadence(now);
}

// Self-check for the C2 cadence, printed once a second under FERROUS_PERF_LOG: asks are the frames
// the pane requested, paints are the updatePaintNode calls they produced, and the ring serial must
// keep advancing for the whole run. A pane that asks but whose serial stops is the stall that used
// to end in a frozen local fallback.
void TextureItem::reportCadence(qint64 now)
{
    static const bool perfLog = qEnvironmentVariableIsSet("FERROUS_PERF_LOG");
    const quint32 paints = m_paintCount.load(std::memory_order_relaxed);
    const quint64 serial = m_engineSource ? m_engineSource->serial() : 0;
    if (serial != m_serialSeen) {
        m_serialSeen = serial;
        m_serialSeenMs = now;
    }
    if (now - m_cadenceLogMs < 1000)
        return;
    const quint32 asks = m_asksSinceLog - m_asksAtLog;

    if (perfLog) {
        const char *path = !m_engineSource ? "local"
                           : (m_enginePainted.load(std::memory_order_relaxed) ? "ring"
                                                                            : "ring->local");
        qint64 lease = 0;
        {
            QMutexLocker lock(&m_lease.mutex);
            lease = m_lease.sinceMs;
        }
        qInfo().noquote() << "[texture] cadence | asks" << asks << "paints"
                          << (paints - m_paintsAtLog) << "| ring frames" << serial
                          << (serial > m_serialAtLog ? "(advancing)" : "(STALLED)")
                          << "| path" << path
                          << "| gen" << (m_engineSource ? m_engineSource->generation() : 0)
                          << "| ring fps" << (m_engineSource ? m_engineSource->fps() : 0.0)
                          << "| leaseMs" << (lease > 0 ? now - lease : 0)
                          << "| enabled" << (m_engineSource && m_engineSource->enabled())
                          << "supported" << (m_engineSource && m_engineSource->supported())
                          << "active" << (m_engineSource && m_engineSource->active())
                          << "recovering" << (m_engineSource && m_engineSource->recovering())
                          << "| interval" << m_lastIntervalMs << "cadence" << m_lastCadenceFps
                          << "delivering" << m_lastDelivering;
    }

    // Acceptance canary: a pane that keeps asking while the ring serial stands still for 2 s is the
    // freeze this fix is about, and it names the refusal so the next run cannot be ambiguous.
    if (m_engineSource && m_engineSource->enabled()
        && m_enginePainted.load(std::memory_order_relaxed) && asks > 0
        && serial != 0 && now - m_serialSeenMs > 2000
        && now - m_lastStallWarnMs > 5000) {
        m_lastStallWarnMs = now;
        qWarning().noquote() << "[texture] preview ring not advancing (" << serial
                             << ") while the pane keeps asking |"
                             << m_engineSource->statusText();
    }

    m_asksAtLog = m_asksSinceLog;
    m_paintsAtLog = paints;
    m_serialAtLog = serial;
    m_cadenceLogMs = now;
}

void TextureItem::updateMappingText()
{
    QString text;
    if (m_engineSource) {
        // No per-frame serial here: it changed 60 times a second, so the QML Text that shows this
        // diagnostic was relaid out every frame and forced a second present per tick.
        text = QStringLiteral("item %1x%2 | engine %3x%4 BGRA8 | gen %5 | "
                              "%6 fps | %7")
                   .arg(size().width(), 0, 'f', 0)
                   .arg(size().height(), 0, 'f', 0)
                   .arg(m_engineSource->width())
                   .arg(m_engineSource->height())
                   .arg(m_engineSource->generation())
                   .arg(m_engineSource->fps(), 0, 'f', 1)
                   .arg(m_engineSource->statusText());
    } else if (m_producer) {
        const qreal dpr = window() ? window()->effectiveDevicePixelRatio() : 0.0;
        text = QStringLiteral("item %1x%2 @ DPR %3 | texture %4x%5 %6 | gen %7 | "
                              "producer %8 fps / %9 ms")
                   .arg(size().width(), 0, 'f', 0)
                   .arg(size().height(), 0, 'f', 0)
                   .arg(dpr, 0, 'f', 3)
                   .arg(m_producer->width())
                   .arg(m_producer->height())
                   .arg(m_producer->formatName())
                   .arg(m_producer->frameSerial())
                   .arg(m_producer->fps(), 0, 'f', 1)
                   .arg(m_producer->cpuMs(), 0, 'f', 2);
    }

    if (text != m_mappingText) {
        m_mappingText = text;
        emit mappingTextChanged();
    }
}

void TextureItem::setHasFrame(bool hasFrame)
{
    if (m_hasFrame == hasFrame) {
        return;
    }
    m_hasFrame = hasFrame;
    emit hasFrameChanged();
}

QSGNode *TextureItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<TextureNode *>(oldNode);
    QQuickWindow *w = window();

    // Render-thread reporting for the tick's cadence gate and self-check.
    m_paintCount.fetch_add(1, std::memory_order_relaxed);
    // Undo the previous frame's claims: only the code below that reaches the picture marks this
    // frame as one that drew the item, and afterFrameEnd of this same frame reads it (a present
    // that did not reach the picture must not close a prefetched lease nothing sampled).
    m_framePainted = false;
    m_acquireAttempted = false;

    // KDDW reparents the guest item into a floating QQuickWindow when the dock
    // floats. The scene-graph wrapper belongs to the old window's RHI, so it
    // cannot be reused across windows. Drop the old pointer (the old scene
    // graph owns and destroys it) and create a fresh wrapper for this window.
    if (node && node->window() != w) {
        qInfo().noquote() << "[texture] preview window changed; recreating QSG wrapper"
                          << static_cast<const void *>(node) << "->" << static_cast<const void *>(w);
        // Close a prefetched lease BEFORE abandoning the wrapper: the old node may never present
        // again (it belongs to the old window's scene graph), and the engine refuses every later
        // acquire of a generation while one of its leases is still held.
        node->releasePendingLease();
        node = nullptr;
    }

    if (!node) {
        node = new TextureNode(this, w);
        node->setOwnsTexture(false);
        node->setFiltering(QSGTexture::Linear);
        node->setProducerToken(m_producerObject.data());
        // A fresh wrapper has no picture yet: the tick must not pace it until something is drawn.
        m_enginePainted.store(false, std::memory_order_relaxed);
    }
    m_node = node;
    // The engine source went away (the pane switched to the pure local path): the old bridge is the
    // only one that can close a pending lease, so do it before the context is cleared.
    if (!m_engineSource && node->leaseHeld())
        node->releasePendingLease();
    node->setEngineContext(m_engineSource,
                           m_engineSource ? m_engineSource->bridge() : nullptr);

    // The controller switches between the engine ring and the local producer
    // as a normal QML binding. Reuse the same window wrapper but drop the old
    // producer's D3D11/QSG resources first.
    if (node->producerToken() != m_producerObject.data()) {
        qInfo().noquote() << "[texture] producer changed; resetting scene-graph resources";
        node->reset();
        node->setProducerToken(m_producerObject.data());
        m_enginePainted.store(false, std::memory_order_relaxed);
    }

    if (w && !m_connectedRenderSignals.exchange(true)) {
        // Direct connections: these run on the scene-graph render thread.
        // Local: the keyed mutex is held for the whole Qt render submission.
        // Engine: the shared fence is waited on before Qt records its draws and
        // signalled from afterFrameEnd, after the frame has been submitted.
        connect(w, &QQuickWindow::beforeRendering, this,
                [this, w] {
                    if (m_node && m_node->window() == w) {
                        m_node->acquireForRender();
                        m_node->waitEngineFrame();
                    }
                },
                Qt::DirectConnection);
        connect(w, &QQuickWindow::afterFrameEnd, this,
                [this, w] {
                    if (!m_node || m_node->window() != w)
                        return;
                    // The keyed mutex of the local fallback is released on every present: the
                    // acquire in beforeRendering takes it whether or not this item was painted.
                    m_node->releaseAfterFrame();
                    const bool painted = m_framePainted;
                    m_framePainted = false;
                    const bool askedInSync = m_acquireAttempted;
                    m_acquireAttempted = false;
                    if (!painted)
                        return; // this present did not draw the pane: keep the prefetched lease
                    // Closes the lease of the frame that was just submitted (the fence is signalled
                    // after submission) and, below, opens the next one at the same point.
                    m_node->finishEngineFrame();
                    // Prefetch AFTER the lease of the frame just submitted was signalled and
                    // released: acquire the newest published slot, bind its QSGTexture and hold
                    // that lease for the next paint (waited on in beforeRendering). Only while the
                    // pane is on screen - a present that reaches a hidden pane must not pull a
                    // preview frame or keep the ring held - and not when this frame's sync already
                    // asked the ring.
                    if (!askedInSync && m_wantFrame.load(std::memory_order_relaxed))
                        m_node->acquireEngineFrame(true);
                },
                Qt::DirectConnection);
        connect(w, &QQuickWindow::sceneGraphInvalidated, this,
                [] {
                    // Qt deletes the item's QSG node tree around this point.
                    // Do not delete the node here; ~TextureNode owns the final
                    // cleanup and notifies us when its pointer is gone.
                    qInfo() << "[texture] sceneGraphInvalidated";
                },
                Qt::DirectConnection);
        qInfo() << "[texture] connected beforeRendering/afterFrameEnd/shutdown hooks";
    }

    node->setRect(QRectF(0.0, 0.0, width(), height()));

    if (!w || width() < 1.0 || height() < 1.0) {
        return node;
    }

    // From here the node is this frame's picture: whichever branch below decides what it samples,
    // the prefetched lease (if one is open) is displayed by this frame and is only finished by the
    // afterFrameEnd that follows its submission. A present that never reached this point did not
    // resync the item, so it keeps the lease rather than guessing that no draw sampled it.
    m_framePainted = true;

    // ------------------------------------------------- engine shared preview
    //
    // The ring frame is acquired and its QSGTexture bound in TextureNode::acquireEngineFrame(),
    // called from afterFrameEnd of the previous frame: the bind marks the node DirtyMaterial, and
    // doing that here (in the sync) is what cost a second full-window composite per painted frame
    // (docs/wip/perf/AUDIT-PREVIEW.md C1). This branch therefore only answers "is a ring frame the
    // picture on screen?" - if it is not, the pane keeps/falls back to the local gradient below,
    // exactly as before.
    if (m_engineSource && m_engineSource->enabled()
        && !m_engineSource->luidMismatch()) {
        EngineBridge *bridge = m_engineSource->bridge();
        QRhi *rhi = w->rhi();
        // While the engine reports a GPU reset the ring has no frames for the duration of the
        // rebuild; keep the last engine texture on screen for the recovery window instead of
        // dropping to the local gradient.
        const qint64 freshWindow = m_engineSource->recovering() ? 5000 : 1500;
        if (bridge && bridge->previewSharedResolved() && rhi
            && rhi->backend() == QRhi::D3D11 && node->engineFresh(freshWindow)) {
            m_enginePainted.store(true, std::memory_order_relaxed);
            setHasFrame(true);
            return node;
        }
        // No ring frame on screen yet (first paint, a dock open or float, a new generation, a
        // stall): fetch one here, in the sync, so the first picture is drawn by this very frame
        // instead of one present later. Only cold paints bind during the sync; the steady state
        // prefetches above.
        if (bridge && bridge->previewSharedResolved() && rhi
            && rhi->backend() == QRhi::D3D11
            && !m_enginePainted.load(std::memory_order_relaxed)) {
            if (node->acquireEngineFrame(false)) {
                m_enginePainted.store(true, std::memory_order_relaxed);
                setHasFrame(true);
                return node;
            }
            // The ring refused this paint (no generation published yet, or every consumer of it
            // leased): afterFrameEnd must not ask again for the same frame, or a stalled ring pays
            // two acquires per painted frame.
            m_acquireAttempted = true;
        }
        // No fresh ring frame (a stall, a generation change, a recovery): the local gradient is
        // what the pane shows, so the tick must not pace it.
        m_enginePainted.store(false, std::memory_order_relaxed);
    } else {
        // The ring is not the source at all (disabled, or the adapters disagree): the local
        // gradient is what this item draws, so the tick has to keep asking every 16 ms.
        m_enginePainted.store(false, std::memory_order_relaxed);
    }

    // The ring is not the picture this frame. Its prefetched lease (if any) is finished by the next
    // afterFrameEnd, which is after this frame's submission - never here: the bound texture may
    // still be the one the render is about to sample, and signalling its fence free from the sync
    // would let the producer overwrite a slot the GPU has not read yet.

    // ------------------------------------------------- local gradient fallback
    if (!m_producer)
        return node;

    const quint64 serial = m_producer->frameSerial();
    if (serial == node->localSerial())
        return node;

    VideoProducer::SharedFrame frame = m_producer->takeFrame();
    if (!frame.isValid()) {
        return node;
    }

    QRhi *rhi = w->rhi();
    if (!rhi || rhi->backend() != QRhi::D3D11) {
        static bool warned = false;
        if (!warned) {
            warned = true;
            qWarning() << "[texture] Qt Quick is not using the D3D11 RHI; cannot import";
        }
        CloseHandle(frame.handle);
        return node;
    }

    const auto *handles =
        static_cast<const QRhiD3D11NativeHandles *>(rhi->nativeHandles());
    auto *qtDevice = handles ? static_cast<ID3D11Device *>(handles->dev) : nullptr;
    if (!qtDevice) {
        qWarning() << "[texture] QRhi D3D11 native handles have no device";
        CloseHandle(frame.handle);
        return node;
    }

    ComPtr<ID3D11Device1> qtDevice1;
    HRESULT hr = qtDevice->QueryInterface(IID_PPV_ARGS(qtDevice1.GetAddressOf()));
    if (FAILED(hr)) {
        qWarning().noquote() << "[texture] ID3D11Device1 unavailable:"
                             << Qt::hex << quint32(hr);
        CloseHandle(frame.handle);
        return node;
    }

    ComPtr<ID3D11Texture2D> native;
    hr = qtDevice1->OpenSharedResource1(frame.handle, IID_PPV_ARGS(
                                                       native.GetAddressOf()));
    CloseHandle(frame.handle);
    if (FAILED(hr)) {
        qWarning().noquote()
            << "[texture] OpenSharedResource1 failed:" << Qt::hex << quint32(hr)
            << "- producer and Qt RHI are probably on different adapters";
        return node;
    }

    QString error;
    if (!node->adoptLocal(native, frame, w, rhi, &error)) {
        qWarning().noquote() << "[texture] adopt failed:" << error;
        return node;
    }

    setHasFrame(true);
    // The local gradient is what the pane now shows: its picture is redrawn in place under the
    // keyed mutex, so the tick must keep requesting a frame every 16 ms (never pace it).
    m_enginePainted.store(false, std::memory_order_relaxed);
    qInfo().noquote() << "[texture] imported" << frame.width << "x" << frame.height
                      << VideoProducer::formatName(frame.format) << "via"
                      << node->path() << "gen" << frame.generation
                      << "qtTexture" << static_cast<const void *>(node->texture());
    return node;
}

void TextureItem::onNodeDestroyed(TextureNode *node)
{
    if (m_node == node) {
        m_node = nullptr;
    }
    m_enginePainted.store(false, std::memory_order_relaxed);
    m_wantFrame.store(false, std::memory_order_relaxed);
    // The lease gate is deliberately NOT touched here: ~TextureNode calls this before it releases
    // the CPU lease, and that release has to be the one that claims the gate or the lease leaks.
}

void TextureItem::releaseResources()
{
    qInfo() << "[texture] releaseResources called";
    if (m_node) {
        m_node->destroyNow();
        delete m_node;
        m_node = nullptr;
        qInfo() << "[texture] released QSG node and imported texture on render thread";
    }
}



