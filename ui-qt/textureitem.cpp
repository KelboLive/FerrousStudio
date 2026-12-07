#include "textureitem.h"
#include "enginebridge.h"
#include "enginepreviewsource.h"
#include "videoproducer.h"

#include <QDebug>
#include <QElapsedTimer>
#include <QHash>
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
#include <cmath>
#include <utility>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {
// One redraw timer for every preview item in the process. A per-item `update()` + `window->update()`
// meant several items fired at different phases and the window presented two to four times per
// 16 ms period (measured 155-199 fps while the engine ran at 60). This collects every live item
// into one tick: it dirties them all and requests the window frame once, in the same callback.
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
                if (!req.window || now - req.lastAsk > 250) {
                    it = m_items.erase(it);
                    continue;
                }
                it.key()->update();
                ++it;
            }
            if (m_items.isEmpty())
                m_timer.stop();
        });
        m_clock.start();
    }

    void request(QQuickItem *item)
    {
        QQuickWindow *w = item->window();
        if (!w)
            return;
        if (!m_items.contains(item)) {
            // A destroyed item/window inside the 250 ms window must not be dereferenced.
            connect(item, &QObject::destroyed, this, [this, item] { m_items.remove(item); });
        }
        m_items.insert(item, PreviewRequest{w, m_clock.elapsed()});
        if (!m_timer.isActive())
            m_timer.start();
    }

private:
    struct PreviewRequest
    {
        QQuickWindow *window = nullptr;
        qint64 lastAsk = 0;
    };
    QHash<QQuickItem *, PreviewRequest> m_items;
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

void requestPreviewFrame(QQuickItem *item)
{
    if (item)
        previewDriver().request(item);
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

} // namespace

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
            if (m_bridge)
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
            if (m_bridge)
                m_bridge->previewSharedRelease(m_enginePendingGeneration);
            m_engineLeaseHeld = false;
        }
        m_enginePendingGeneration = 0;
        m_engineWaited = false;
    }

private:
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
    }

    struct Retired
    {
        ComPtr<ID3D11Texture2D> native;
        ComPtr<IDXGIKeyedMutex> mutex;
    };

    QPointer<TextureItem> m_owner;
    QQuickWindow *m_window = nullptr;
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
        ensureRequestedSize(true);
        update();
    });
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
        // Do not schedule a scene-graph sync from inside QML construction: KDDW re-parents this dock
        // in the same event-loop turn, and updatePaintNode racing that invalidation is where the
        // first-run access violation (0xC0000005 at instruction pointer 0) lived. One turn later the
        // window is settled; the preview is one frame later at worst.
        EnginePreviewSource *armed = m_engineSource;
        QMetaObject::invokeMethod(this, [this, armed]() {
            if (m_engineSource != armed)
                return;
            qInfo().noquote() << "[texture] engine producer armed after construction";
            m_tick.start();
            update();
        }, Qt::QueuedConnection);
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
        m_lastSerial = m_producer->frameSerial();
    }

    if (m_producer || m_engineSource) {
        m_tick.start();
        ensureRequestedSize(true);
        update();
    } else {
        m_tick.stop();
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

void TextureItem::onTick()
{
    if (!m_producer && !m_engineSource) {
        return;
    }

    QQuickWindow *w = window();
    const bool visible = w && w->isVisible() && isVisible() &&
                         w->visibility() != QWindow::Minimized &&
                         w->visibility() != QWindow::Hidden;
    if (m_producer)
        m_producer->setPaused(!visible);
    if (!visible) {
        return;
    }

    ensureRequestedSize(false);

    const quint64 serial = m_engineSource ? m_engineSource->serial()
                                          : m_producer->frameSerial();
    // The engine ring publishes with its own serial; serial is only refreshed
    // inside updatePaintNode, so an unchanged serial must not stop the poll.
    // Re-poll every tick while the engine preview is enabled so a slow or
    // stalled engine cannot break the acquire -> Wait -> draw -> signal loop.
    const bool engineLive = m_engineSource && m_engineSource->enabled();
    if (serial != m_lastSerial || engineLive)
        m_lastSerial = serial;

    // Report liveness only. The shared driver marks every live item dirty and requests one window
    // frame per 16 ms, so several preview items cannot present several times per period.
    requestPreviewFrame(this);

    // 1 Hz is plenty for a diagnostic overlay; refreshing it every tick made the text itself a
    // second reason to repaint.
    if (!m_mappingClock.isValid() || m_mappingClock.elapsed() >= 1000) {
        m_mappingClock.restart();
        updateMappingText();
    }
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

    // KDDW reparents the guest item into a floating QQuickWindow when the dock
    // floats. The scene-graph wrapper belongs to the old window's RHI, so it
    // cannot be reused across windows. Drop the old pointer (the old scene
    // graph owns and destroys it) and create a fresh wrapper for this window.
    if (node && node->window() != w) {
        qInfo().noquote() << "[texture] preview window changed; recreating QSG wrapper"
                          << static_cast<const void *>(node) << "->" << static_cast<const void *>(w);
        node = nullptr;
    }

    if (!node) {
        node = new TextureNode(this, w);
        node->setOwnsTexture(false);
        node->setFiltering(QSGTexture::Linear);
        node->setProducerToken(m_producerObject.data());
    }
    m_node = node;
    node->setEngineContext(m_engineSource,
                           m_engineSource ? m_engineSource->bridge() : nullptr);

    // The controller switches between the engine ring and the local producer
    // as a normal QML binding. Reuse the same window wrapper but drop the old
    // producer's D3D11/QSG resources first.
    if (node->producerToken() != m_producerObject.data()) {
        qInfo().noquote() << "[texture] producer changed; resetting scene-graph resources";
        node->reset();
        node->setProducerToken(m_producerObject.data());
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
                    if (m_node && m_node->window() == w) {
                        m_node->releaseAfterFrame();
                        m_node->finishEngineFrame();
                    }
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

    // ------------------------------------------------- engine shared preview
    if (m_engineSource && m_engineSource->enabled()
        && !m_engineSource->luidMismatch()) {
        EngineBridge *bridge = m_engineSource->bridge();
        QRhi *rhi = w->rhi();
        // While the engine reports a GPU reset the ring has no frames for the
        // duration of the rebuild; keep the last engine texture on screen for
        // the recovery window instead of dropping to the local gradient.
        const qint64 freshWindow = m_engineSource->recovering() ? 5000 : 1500;
        if (bridge && bridge->previewSharedResolved() && rhi
            && rhi->backend() == QRhi::D3D11) {
            QString error;
            if (!node->ensureEngineDevice(w, &error)) {
                static bool warnedDevice = false;
                if (!warnedDevice) {
                    warnedDevice = true;
                    qWarning().noquote() << "[texture] engine consumer unavailable:"
                                         << error;
                }
                // fall through to the local producer
            } else {
                FerrousSharedPreview preview{};
                const qint32 code = bridge->previewSharedAcquire(&preview);
                if (code != FERROUS_OK) {
                    if (code != FERROUS_E_AGAIN)
                        m_engineSource->noteAcquireFailure(code);
                    // Keep the last engine texture through a short stall or a
                    // generation change; otherwise use the local gradient.
                    if (node->engineFresh(freshWindow))
                        return node;
                } else if (preview.generation == 0
                           || preview.texture_handle == nullptr
                           || preview.fence_handle == nullptr) {
                    bridge->previewSharedRelease(preview.generation);
                } else if (!node->luidMatches(preview.adapter_luid)) {
                    m_engineSource->noteLuidMismatch(preview.adapter_luid,
                                                     node->qtLuid());
                    bridge->previewSharedRelease(preview.generation);
                } else {
                    TextureNode::EngineSlot *slot =
                        node->ensureEngineSlot(preview, w, rhi, &error);
                    if (!slot) {
                        qWarning().noquote() << "[texture] engine slot import failed:"
                                             << error;
                        m_engineSource->noteAcquireFailure(FERROUS_E_ENGINE);
                        bridge->previewSharedRelease(preview.generation);
                        if (node->engineFresh(freshWindow))
                            return node;
                    } else {
                        node->beginEngineFrame(preview, slot);
                        node->noteEngineFrame();
                        m_engineSource->noteFrame(preview.serial,
                                                  int(preview.width),
                                                  int(preview.height),
                                                  preview.slot,
                                                  preview.generation);
                        setHasFrame(true);
                        static quint64 loggedGeneration = 0;
                        if (loggedGeneration != preview.generation) {
                            loggedGeneration = preview.generation;
                            qInfo().noquote()
                                << "[texture] engine shared frame"
                                << preview.width << "x" << preview.height
                                << "BGRA8 gen" << preview.generation << "slot"
                                << preview.slot << "signal"
                                << preview.signal_value << "qtTexture"
                                << static_cast<const void *>(node->texture());
                        }
                        return node;
                    }
                }
            }
        }
    }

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



