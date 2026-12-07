#include "filterpreviewitem.h"

#include "enginebridge.h"
#include "textureitem.h"

#include <QDebug>
#include <QMutexLocker>
#include <QPointer>
#include <QQuickWindow>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QtQuick/qsgtexture_platform.h>
#include <rhi/qrhi.h>
#include <rhi/qrhi_platform.h>

#include <d3d11.h>
#include <d3d11_4.h>
#include <dxgi1_2.h>
#include <wrl/client.h>

#include <algorithm>
#include <chrono>
#include <utility>
#include <vector>

using Microsoft::WRL::ComPtr;

// ---------------------------------------------------------------------------
// Helpers. The lease/fence bookkeeping is shared with the pane and the multiview grid
// (textureitem.h: PreviewLease, claimPreviewLease, signalPreviewFenceFree); only the two mechanical
// bits those keep private live here - opening a native D3D11 texture as a QSGTexture and naming the
// adapter.
// ---------------------------------------------------------------------------
namespace {

// The engine target this item draws. Studio mode's Preview dock draws the same target; the engine
// decides which source it composes (FILTERS-AB §3.4: studio wins and the status says so).
constexpr char kTargetName[] = "preview";
// The rate the A/B target is enabled at (FILTERS-AB §5 step 6: "consumers = 1, max_fps = 30"). The
// measured ring rate replaces it for the paint gate once a few frames are in.
constexpr int kTargetFps = 30;

QSGTexture *openSharedTexture(ID3D11Texture2D *native, const QSize &size, QQuickWindow *window,
                              QRhi *rhi, QString *error)
{
    QRhiTexture *rhiTexture = rhi->newTexture(QRhiTexture::BGRA8, size, 1, {});
    if (!rhiTexture) {
        *error = QStringLiteral("QRhiTexture allocation failed");
        return nullptr;
    }
    // Native ownership is not taken by QRhiTexture::createFrom(): the slot keeps the opened
    // ID3D11Texture2D alive for as long as its generation does.
    if (!rhiTexture->createFrom({reinterpret_cast<quint64>(native), 0})) {
        *error = QStringLiteral("QRhiTexture::createFrom(BGRA8) failed");
        delete rhiTexture;
        return nullptr;
    }
    QSGTexture *qsg = window->createTextureFromRhiTexture(rhiTexture,
                                                          QQuickWindow::TextureIsOpaque);
    if (!qsg) {
        // createTextureFromRhiTexture did not take ownership on failure.
        *error = QStringLiteral("createTextureFromRhiTexture failed");
        delete rhiTexture;
    }
    return qsg;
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

bool codeIsRetryable(qint32 code)
{
    return code == FERROUS_E_AGAIN || code == FERROUS_E_BUSY;
}

} // namespace

// ---------------------------------------------------------------------------
// QSG node: one quad sampling the ring slot the lease named. The texture, fence and QSGTexture are
// cached per (generation, slot, consumer) - the engine hands every concurrent lessor its own fence
// on the same slot - and a generation change retires the previous generation's textures for a few
// frames (the GPU may still be sampling the last submitted frame).
//
// The node is the item's whole scene-graph content (unlike the multiview grid's node, which parents
// one child per tile): one picture, one rect, letterboxed by placePicture().
// ---------------------------------------------------------------------------
class FilterPreviewNode : public QSGSimpleTextureNode
{
public:
    struct RingTexture
    {
        quint64 generation = 0;
        quint32 index = 0;
        quint32 consumer = 0;
        QSize size;
        ComPtr<ID3D11Texture2D> texture;
        ComPtr<ID3D11Fence> fence;
        QSGTexture *qsg = nullptr;
        quint64 lastSignalled = 0;
    };

    struct RetiredGeneration
    {
        // Not `slots`: Qt's lowercase `slots` macro expands to nothing (projectorwindow.cpp).
        std::vector<RingTexture> entries;
        int frames = 0;
    };

    FilterPreviewNode(FilterPreviewItem *owner, QQuickWindow *window)
        : m_owner(owner)
        , m_window(window)
        , m_leaseGate(owner ? owner->leaseGate() : nullptr)
    {
        setOwnsTexture(false);
        setFiltering(QSGTexture::Linear);
    }

    ~FilterPreviewNode() override
    {
        if (m_owner)
            m_owner->onNodeDestroyed(this);
        else
            // The item is gone, so its gate is gone with it: nothing left to claim against.
            m_leaseGate = nullptr;
        // The RHI may already be gone (releaseResources() did not run): detach without deleting the
        // QSGTextures, but still close the CPU lease so the engine is not held up.
        releasePendingLease();
        clearSlots(false);
    }

    QQuickWindow *window() const { return m_window; }
    bool leaseHeld() const { return m_leaseHeld; }
    bool hasPicture() const { return m_qsg != nullptr && !m_suspended; }
    quint64 paintedGeneration() const { return m_generationPainted; }

    void destroyNow()
    {
        releasePendingLease();
        clearSlots(true);
        m_qsg = nullptr;
        m_suspended = true;
        setRect(QRectF());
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
        qInfo().noquote() << "[filter-ab] consumer on Qt adapter LUID"
                          << QString::number(m_qtLuid, 16);
        return true;
    }

    qint64 qtLuid() const { return m_qtLuid; }
    bool luidMatches(qint64 engineLuid) const { return engineLuid == m_qtLuid; }

    RingTexture *ensureTexture(const FerrousSharedPreview &preview, QQuickWindow *window,
                               QRhi *rhi, QString *error)
    {
        const QSize size(int(preview.width), int(preview.height));
        if (size.width() <= 0 || size.height() <= 0) {
            *error = QStringLiteral("preview picture has an empty size");
            return nullptr;
        }

        const bool newGeneration = preview.generation != m_generation;
        if (!newGeneration) {
            for (RingTexture &entry : m_textures) {
                if (entry.index == preview.slot && entry.consumer == preview.consumer_index)
                    return &entry;
            }
        }

        RingTexture created;
        created.generation = preview.generation;
        created.index = preview.slot;
        created.consumer = preview.consumer_index;
        created.size = size;

        // Borrowed NT handles: open them on the window's device and never CloseHandle.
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
        created.qsg = openSharedTexture(created.texture.Get(), size, window, rhi, error);
        if (!created.qsg)
            return nullptr;

        if (newGeneration) {
            // Retire the previous generation's opened resources for a few frames: the GPU may still
            // be sampling the last submitted frame.
            if (!m_textures.empty()) {
                m_retired.push_back({std::move(m_textures), 0});
                m_textures.clear();
            }
            m_generation = preview.generation;
            qInfo().noquote() << "[filter-ab] preview ring generation ->" << preview.generation
                              << size << "BGRA8";
        }
        m_textures.push_back(std::move(created));
        return &m_textures.back();
    }

    // The lease and the slot are recorded together: the gate entry is what lets the GUI tick close
    // a lease whose present never came, so it must exist the moment the texture is bound.
    void beginFrame(const FerrousSharedPreview &preview, RingTexture *slot)
    {
        // Safety net: if afterFrameEnd was skipped, finish the previous lease first.
        if (m_leaseHeld)
            finishFrame();

        m_pendingFence = slot->fence;
        m_pendingFree = preview.free_value;
        m_pendingSignal = preview.signal_value;
        m_pendingGeneration = preview.generation;
        m_pendingSlotIndex = preview.slot;
        m_pendingConsumer = preview.consumer_index;
        m_leaseHeld = true;
        m_waited = false;

        m_qsg = slot->qsg;
        m_textureSize = slot->size;
        m_suspended = false;
        m_generationPainted = preview.generation;
        setTexture(slot->qsg);

        m_leaseRecorded = false;
        if (m_leaseGate) {
            QMutexLocker lock(&m_leaseGate->mutex);
            // Never overwrite a lease another wrapper recorded (on a dock float the old node's entry
            // can still be open while this node takes its first lease); that lease is closed by its
            // own owner, and overwriting it would let one of the two release the other's generation.
            if (m_leaseGate->token == 0) {
                m_leaseGate->generation = preview.generation;
                m_leaseGate->sinceMs = steadyNowMs();
                m_leaseGate->fenceHandle = reinterpret_cast<quintptr>(preview.fence_handle);
                m_leaseGate->freeValue = preview.free_value;
                m_leaseGate->consumerIndex = preview.consumer_index;
                m_leaseGate->adapterLuid = preview.adapter_luid;
                m_leaseGate->paintsAtAcquire = m_owner ? m_owner->paintCount() : 0;
                // Always the sync: this lease is sampled by the frame being synced, so the pane's
                // "no draw referenced the texture" proof (a paint count that did not move) does not
                // apply here. The watchdog only steps in when no present comes at all.
                m_leaseGate->fromAfterFrameEnd = false;
                m_leaseGate->token = ++m_leaseTokenSeed;
                m_leaseRecorded = true;
            }
        }
    }

    void waitFrame()
    {
        if (m_waited || !m_pendingFence)
            return;
        m_waited = true;
        if (!m_context4)
            return;
        // GPU-side wait on the render thread, before Qt records its draws: never a CPU spin and
        // never a keyed mutex (there is none on the engine path).
        const HRESULT hr = m_context4->Wait(m_pendingFence.Get(), m_pendingSignal);
        if (FAILED(hr)) {
            qWarning().noquote() << "[filter-ab] ID3D11DeviceContext4::Wait failed (0x"
                                 << QString::number(quint32(hr), 16) << ")";
            if (m_owner)
                m_owner->noteDeviceError(int(hr));
        }
    }

    void finishFrame()
    {
        signalFreeIfNeeded();
        if (m_leaseHeld) {
            if (m_bridge && claimCpuLease())
                m_bridge->previewSharedRelease(m_pendingGeneration);
            m_leaseHeld = false;
        }
        m_leaseRecorded = false;

        m_pendingGeneration = 0;
        m_waited = false;

        for (RetiredGeneration &retired : m_retired)
            ++retired.frames;
        while (!m_retired.empty() && m_retired.front().frames > 8) {
            for (RingTexture &entry : m_retired.front().entries) {
                if (entry.qsg && m_window && m_window->rhi())
                    delete entry.qsg;
            }
            m_retired.erase(m_retired.begin());
        }
    }

    // Release before abandon: the wrapper this node belongs to will not present again (a dock float
    // into a new window, a scene-graph reset, destruction), so the lease must be closed here - the
    // engine refuses every later acquire of a generation while one of its leases is held.
    void releasePendingLease()
    {
        if (m_pendingFence) {
            if (m_context4 && m_pendingFence->GetCompletedValue() < m_pendingFree) {
                m_context4->Signal(m_pendingFence.Get(), m_pendingFree);
                m_context4->Flush();
            }
            m_pendingFence.Reset();
        }
        if (m_leaseHeld) {
            if (m_bridge && claimCpuLease())
                m_bridge->previewSharedRelease(m_pendingGeneration);
            m_leaseHeld = false;
        }
        m_leaseRecorded = false;
        m_pendingGeneration = 0;
        m_waited = false;
    }

    // Closes out an acquire that is not going to be painted (a bad handle, a LUID mismatch, an
    // import failure): open the fence the lease named, signal free_value on it, release. The
    // producer only stops waiting on a slot when every consumer that acquired it has signalled
    // free, so dropping a lease without this is a permanent GPU wait on that slot.
    void abandonLease(const FerrousSharedPreview &preview)
    {
        if (m_context4 && m_device5 && preview.fence_handle && preview.free_value > 0) {
            ComPtr<ID3D11Fence> fence;
            const HRESULT hr = m_device5->OpenSharedFence(
                static_cast<HANDLE>(preview.fence_handle), IID_PPV_ARGS(fence.GetAddressOf()));
            if (SUCCEEDED(hr) && fence) {
                if (fence->GetCompletedValue() < preview.free_value)
                    m_context4->Signal(fence.Get(), preview.free_value);
                m_context4->Flush();
            } else if (!m_abandonWarned) {
                m_abandonWarned = true;
                qWarning().noquote()
                    << "[filter-ab] could not open the acquired fence to sign it free (0x"
                    << QString::number(quint32(hr), 16) << ")";
            }
        }
        if (m_bridge)
            m_bridge->previewSharedRelease(preview.generation);
    }

    // No picture this frame (paused, no generation yet, a generation change): draw nothing. The
    // bound QSGTexture stays (QSGSimpleTextureNode::setTexture asserts a non-null texture); an empty
    // rect is what removes the quad.
    void suspendPicture()
    {
        m_suspended = true;
        setRect(QRectF());
    }

    // Places the last accepted picture into `box` (the item's rect), preserving its aspect and
    // centring it: the pane letterboxes the canvas picture instead of stretching it to the frame.
    void placePicture(const QRectF &box)
    {
        if (m_suspended || m_qsg == nullptr || m_textureSize.isEmpty()
            || box.width() < 1.0 || box.height() < 1.0) {
            setRect(QRectF());
            return;
        }
        const qreal scale = std::min(box.width() / qreal(m_textureSize.width()),
                                     box.height() / qreal(m_textureSize.height()));
        const QSizeF fitted(qreal(m_textureSize.width()) * scale,
                            qreal(m_textureSize.height()) * scale);
        setRect(QRectF(box.x() + (box.width() - fitted.width()) / 2.0,
                       box.y() + (box.height() - fitted.height()) / 2.0, fitted.width(),
                       fitted.height()));
    }

    void setBridge(EngineBridge *bridge) { m_bridge = bridge; }

private:
    // Exactly one side may release a generation lease (the engine's release is generation-scoped,
    // so a second release frees another consumer's lease). Claiming goes through the item's gate;
    // whoever loses only signals the fence, which is still exactly once. A lease this node never
    // recorded (the gate was still open for the previous wrapper) is nobody else's to claim, so it
    // releases here.
    bool claimCpuLease()
    {
        if (m_leaseGate == nullptr)
            return true; // no watchdog exists to compete with: this release is the only one
        if (!m_leaseRecorded)
            return true;
        return claimPreviewLease(m_leaseGate).valid();
    }

    void signalFreeIfNeeded()
    {
        if (!m_pendingFence)
            return;
        RingTexture *slot = findTexture(m_pendingGeneration, m_pendingSlotIndex, m_pendingConsumer);
        // The engine publishes free_value = signal_value + 1, so this Signal moves the slot's fence
        // past the value we waited on. The lastSignalled guard only suppresses a duplicate
        // afterFrameEnd for the same lease.
        if (m_context4 && (!slot || m_pendingFree > slot->lastSignalled)) {
            const HRESULT hr = m_context4->Signal(m_pendingFence.Get(), m_pendingFree);
            if (FAILED(hr)) {
                qWarning().noquote() << "[filter-ab] slot Signal failed (0x"
                                     << QString::number(quint32(hr), 16) << ")";
                if (m_owner)
                    m_owner->noteDeviceError(int(hr));
            }
            if (slot)
                slot->lastSignalled = m_pendingFree;
            m_context4->Flush();
        }
        m_pendingFence.Reset();
    }

    RingTexture *findTexture(quint64 generation, quint32 index, quint32 consumer)
    {
        for (RingTexture &entry : m_textures) {
            if (entry.generation == generation && entry.index == index
                && entry.consumer == consumer)
                return &entry;
        }
        for (RetiredGeneration &retired : m_retired) {
            for (RingTexture &entry : retired.entries) {
                if (entry.generation == generation && entry.index == index
                    && entry.consumer == consumer)
                    return &entry;
            }
        }
        return nullptr;
    }

    void clearSlots(bool deleteTextures)
    {
        // The bound QSGTexture is one of the slots' (or null), so it is dropped with them; never
        // call setTexture(nullptr) (QSGSimpleTextureNode::setTexture asserts on null).
        auto drop = [deleteTextures, this](RingTexture &entry) {
            if (entry.qsg && deleteTextures && m_window && m_window->rhi())
                delete entry.qsg;
            entry.qsg = nullptr;
        };
        for (RingTexture &entry : m_textures)
            drop(entry);
        for (RetiredGeneration &retired : m_retired)
            for (RingTexture &entry : retired.entries)
                drop(entry);
        m_textures.clear();
        m_retired.clear();
        m_generation = 0;
        m_generationPainted = 0;
        m_qsg = nullptr;
        m_textureSize = QSize();
    }

    QPointer<FilterPreviewItem> m_owner;
    QQuickWindow *m_window = nullptr;
    // The item's lease gate (see textureitem.h). Cleared if the item is gone.
    PreviewLease *m_leaseGate = nullptr;
    // Lease serial: a gate entry can never be confused with a later lease of the same generation.
    quint64 m_leaseTokenSeed = 0;
    // Whether this node's lease is the one the item's gate currently records (see beginFrame).
    bool m_leaseRecorded = false;
    EngineBridge *m_bridge = nullptr;

    ComPtr<ID3D11Device1> m_device1;
    ComPtr<ID3D11Device5> m_device5;
    ComPtr<ID3D11DeviceContext4> m_context4;
    qint64 m_qtLuid = 0;
    bool m_deviceReady = false;
    bool m_abandonWarned = false;

    std::vector<RingTexture> m_textures;
    std::vector<RetiredGeneration> m_retired;
    quint64 m_generation = 0;
    quint64 m_generationPainted = 0;
    QSGTexture *m_qsg = nullptr;
    // The slot's pixel size: placePicture() fits it into the item's rect.
    QSize m_textureSize;
    bool m_suspended = true;

    quint64 m_pendingSignal = 0;
    quint64 m_pendingFree = 0;
    quint64 m_pendingGeneration = 0;
    quint32 m_pendingSlotIndex = 0;
    quint32 m_pendingConsumer = 0;
    ComPtr<ID3D11Fence> m_pendingFence;
    bool m_leaseHeld = false;
    bool m_waited = false;
};

// ---------------------------------------------------------------------------
// FilterPreviewItem
// ---------------------------------------------------------------------------

FilterPreviewItem::FilterPreviewItem(EngineBridge *bridge, QQuickItem *parent)
    : QQuickItem(parent)
    , m_bridge(bridge)
{
    setFlag(ItemHasContents, true);
    m_tick.setInterval(16);
    m_tick.setTimerType(Qt::PreciseTimer);
    m_fpsClock.start();
    connect(&m_tick, &QTimer::timeout, this, &FilterPreviewItem::onTick);

    connect(this, &QQuickItem::visibleChanged, this, [this] {
        // Withdraw in the same event-loop turn the visibility changed, not on the next tick: a
        // closed dock, a collapsed block, the comparison switched off.
        refreshActivity();
        if (!isVisible()) {
            cancelPreviewFrame(this);
            update();
        }
    });

    connect(this, &QQuickItem::windowChanged, this, [this](QQuickWindow *window) {
        m_connectedRenderSignals.store(false);
        if (window) {
            // Minimising does not change the item's own `visible`; the window's visibility is the
            // only signal for it. One connection per window: the lambda is scoped to this item.
            connect(window, &QQuickWindow::visibilityChanged, this,
                    [this] { refreshActivity(); });
        }
        // The item may be created while the dock is already open: settle one turn later, when the
        // dock's own visibility and the window exist.
        scheduleActivityCheck();
        update();
    });

    // Construction happens inside the panel's completion; the dock may still be hidden. The first
    // check runs from the event loop (never synchronously: KDDW re-parents the guest item in the
    // same turn, and arming a ring from inside construction is what the pane's note warns about).
    scheduleActivityCheck();

    if (m_bridge != nullptr) {
        // The dock can be open before the engine finishes starting: `ready` is what makes the ring
        // requestable, and the status poll is the only signal for it. No timer of our own.
        connect(m_bridge, &EngineBridge::statusChanged, this, [this] { refreshActivity(); });
    }
}

FilterPreviewItem::~FilterPreviewItem()
{
    m_tick.stop();
    cancelPreviewFrame(this);
    // The node is owned by the scene graph and destroyed on the render thread; releaseResources()
    // is the normal deletion point.
}

void FilterPreviewItem::scheduleActivityCheck()
{
    QMetaObject::invokeMethod(this, [this] { refreshActivity(); }, Qt::QueuedConnection);
}

void FilterPreviewItem::setExpectedGeneration(qulonglong generation)
{
    const qulonglong current = m_expectedGeneration.load(std::memory_order_relaxed);
    if (current == generation)
        return;
    m_expectedGeneration.store(generation, std::memory_order_relaxed);
    emit expectedGenerationChanged();
    // A new generation is a new ring (a resize, a re-enable, a device loss): drop the painted
    // picture and let the next sync re-open it. Generation 0 is "the engine has not published yet"
    // and has nothing to clear.
    const quint64 painted = m_ringGeneration.load(std::memory_order_relaxed);
    if (generation != 0 && painted != 0 && painted != generation) {
        m_clearPicture.store(true, std::memory_order_relaxed);
        setHasFrame(false);
        // Sync now rather than on the next 16 ms tick: the pane shows the empty state at once. An
        // invisible pane needs nothing (its next activation starts empty anyway).
        if (isVisible())
            requestPreviewFrame(this);
        update();
    }
}

void FilterPreviewItem::geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size())
        update();
}

bool FilterPreviewItem::shouldBeActive() const
{
    if (m_bridge == nullptr || !m_bridge->running() || !m_bridge->ready())
        return false;
    if (!m_bridge->previewSharedTargetResolved())
        return false;
    QQuickWindow *w = window();
    if (w == nullptr || !w->isVisible())
        return false;
    if (w->visibility() == QWindow::Minimized || w->visibility() == QWindow::Hidden)
        return false;
    // The shell's own exposure monitor (EngineBridge::previewExposed): a hidden-to-tray or cloaked
    // main window must not keep the A/B compose alive. Coverage by another window is not detectable.
    if (!m_bridge->previewExposed())
        return false;
    // Effective visibility: a closed dock, a dock tab that is not current, a collapsed block, or the
    // panel's own `visible` when the comparison is off.
    return isVisible();
}

void FilterPreviewItem::refreshActivity()
{
    const bool want = shouldBeActive();
    if (want == m_active.load(std::memory_order_relaxed))
        return;
    setActive(want);
}

void FilterPreviewItem::setActive(bool active)
{
    if (!active) {
        m_active.store(false, std::memory_order_relaxed);
        if (m_ringEnabled && m_bridge != nullptr) {
            // Withdraws only this owner's interest in the "preview" target; studio mode's Preview
            // dock (the target's other shell owner) keeps it if it still wants it, and this item
            // re-joins from its tick if the other side withdrew first.
            m_bridge->previewSharedDisableFilterPreview();
            m_ringEnabled = false;
            m_ringConsumers = 0;
        }
        m_reenableAttempts = 0;
        m_lastReenableMs = 0;
        m_enableAtMs = 0;
        m_luidMismatch.store(false, std::memory_order_relaxed);
        cancelPreviewFrame(this);
        // The last picture is dropped, not frozen (FILTERS-AB §4.5): the next activation starts from
        // the empty state and re-opens the ring.
        m_clearPicture.store(true, std::memory_order_relaxed);
        setHasFrame(false);
        m_cadenceLogMs = 0;
        reportCadence(steadyNowMs());
        setStateText(QStringLiteral("comparison off"));
        emit activeChanged();
        update();
        bool leaseOpen = false;
        {
            QMutexLocker lock(&m_lease.mutex);
            leaseOpen = m_lease.token != 0;
        }
        if (!leaseOpen && m_releasePending == 0)
            m_tick.stop();
        return;
    }

    m_active.store(true, std::memory_order_relaxed);
    m_reenableAttempts = 0;
    m_lastReenableMs = 0;
    m_asksSinceLog = 0;
    m_paintsAtLog = m_paintCount.load(std::memory_order_relaxed);
    m_cadenceLogMs = 0;
    if (!m_tick.isActive())
        m_tick.start();
    ensureRing(steadyNowMs());
    emit activeChanged();
    qInfo().noquote() << "[filter-ab] A/B preview active | ring"
                      << (m_ringEnabled ? "on" : EngineBridge::codeName(m_ringCode))
                      << "| consumers" << m_ringConsumers;
    requestPreviewFrame(this, 0);
    update();
}

// Joins (or re-joins) the "preview" target. The owner bit and the one-consumer shape live in
// EngineBridge: the first owner enables the target, a repeat join is idempotent (the engine
// compares the config), and a withdraw disables it only when no other shell owner is on it.
void FilterPreviewItem::ensureRing(qint64 now)
{
    if (m_bridge == nullptr)
        return;
    const qint32 code = m_bridge->previewSharedEnableFilterPreview();
    m_ringCode = code;
    const bool enabled = code == FERROUS_OK || codeIsRetryable(code);
    m_ringEnabled = enabled;
    m_ringConsumers = EngineBridge::kFilterPreviewConsumers;
    if (enabled)
        m_enableAtMs = now;
    // A definitive refusal is the engine saying the renderer cannot publish a shared canvas (a CPU
    // compositor, no Direct3D 12): the pane keeps the bridge's reason and the tick's retry is
    // bounded, so a CPU machine does not call into the FFI every tick.
    if (!enabled)
        qInfo().noquote() << "[filter-ab] preview target unavailable ->"
                          << EngineBridge::codeName(code);
}

void FilterPreviewItem::onTick()
{
    const qint64 now = steadyNowMs();

    // A release taken over from the render thread whose bounded release ran into the engine mutex
    // deadline. The fence was already raised, so only the engine's lease count is outstanding:
    // retry without waiting.
    if (m_releasePending != 0) {
        if (m_bridge == nullptr
            || m_bridge->previewSharedReleaseBounded(m_releasePending, 0) != FERROUS_E_BUSY)
            m_releasePending = 0;
    }

    // The abandoned-lease watchdog (docs/wip/perf/AUDIT-PREVIEW.md C1/C2, textureitem.h
    // `PreviewLease`). A lease normally lives one painted frame; one that no present closed means
    // the wrapper cannot present any more (a hidden dock, a float, a minimised window, a stopped
    // render thread). Signal the slot free before releasing: a lease released without its free
    // value leaves the producer staging a GPU wait on that slot forever.
    qint64 leaseSince = 0;
    {
        QMutexLocker lock(&m_lease.mutex);
        leaseSince = m_lease.sinceMs;
    }
    if (leaseSince > 0 && now - leaseSince > kLeaseSignalDeadlineMs) {
        const PreviewLeaseClaim stale = claimPreviewLease(&m_lease);
        if (stale.valid()) {
            QString error;
            if (!signalPreviewFenceFree(stale.fenceHandle, stale.freeValue, stale.adapterLuid,
                                        &error)) {
                qWarning().noquote() << "[filter-ab] abandoned lease: could not signal the slot "
                                        "free |"
                                     << error << "| gen" << stale.generation << "value"
                                     << stale.freeValue;
            }
            if (m_bridge != nullptr) {
                const qint32 code = m_bridge->previewSharedReleaseBounded(stale.generation, 0);
                if (code == FERROUS_E_BUSY)
                    m_releasePending = stale.generation;
            }
            if (now - m_lastLeaseWarnMs > 2000) {
                m_lastLeaseWarnMs = now;
                qWarning().noquote()
                    << "[filter-ab] lease held for" << (now - stale.sinceMs)
                    << "ms with no present; released gen" << stale.generation
                    << "and signalled the slot free | value" << stale.freeValue;
            }
        }
    }

    // Open, visible, engine up: otherwise withdraw. Re-checked here so a window that was minimised
    // without a visibility signal cannot keep the target.
    refreshActivity();

    if (m_active.load(std::memory_order_relaxed)) {
        if (!m_ringEnabled && (m_lastReenableMs == 0 || now - m_lastReenableMs > 1000)) {
            m_lastReenableMs = now;
            ensureRing(now);
        }
        // Stall re-join: the target is idle while the pane keeps asking (another owner withdrew it,
        // a settings apply rebuilt it). The enable is the idempotent join, so no generation is
        // rebuilt for one pane's missed frames.
        const quint64 serial = m_serial.load(std::memory_order_relaxed);
        const qint64 last = m_lastFrameMs.load(std::memory_order_relaxed);
        const qint64 reference = std::max(m_enableAtMs, last);
        if (m_ringEnabled && reference > 0 && now - reference > 4000 && m_reenableAttempts < 2
            && (m_lastReenableMs == 0 || now - m_lastReenableMs > 5000)) {
            ++m_reenableAttempts;
            m_lastReenableMs = now;
            ensureRing(now);
            qInfo().noquote() << "[filter-ab] preview ring idle (serial" << serial
                              << "); re-joined (attempt" << m_reenableAttempts << ") ->"
                              << EngineBridge::codeName(m_ringCode);
        }

        const int cadence = previewRingCadenceFps(m_measuredFps, kTargetFps);
        const int intervalMs =
            int(std::min<qint64>(previewRingGapMs(cadence), kPreviewIdleHeartbeatMs));
        ++m_asksSinceLog;
        requestPreviewFrame(this, intervalMs);
    }

    // A picture is live while the last lease is fresh. A GPU rebuild keeps the last frame's picture
    // on screen for its recovery window instead of blanking the pane for the duration.
    const bool recovering = m_bridge != nullptr && m_bridge->gpuRecovering();
    const qint64 lastFrame = m_lastFrameMs.load(std::memory_order_relaxed);
    const bool live = m_active.load(std::memory_order_relaxed) && lastFrame > 0
                      && (now - lastFrame) < (recovering ? 5000 : 1500);
    setHasFrame(live);

    // The picture size and generation the render thread reported (atomics; this is the GUI thread).
    setFrameSize(QSize(int(m_frameWidth.load(std::memory_order_relaxed)),
                       int(m_frameHeight.load(std::memory_order_relaxed))));
    const quint64 generation = m_ringGeneration.load(std::memory_order_relaxed);
    if (generation != m_reportedGeneration) {
        m_reportedGeneration = generation;
        emit ringGenerationChanged();
    }

    if (live) {
        setStateText(QStringLiteral("live preview ring"));
    } else if (m_luidMismatch.load(std::memory_order_relaxed)) {
        setStateText(QStringLiteral("adapter mismatch"));
    } else if (m_deviceError.load(std::memory_order_relaxed) != 0) {
        setStateText(QStringLiteral("device error"));
    } else if (!m_ringEnabled) {
        setStateText(QStringLiteral("preview ring unavailable (%1)")
                         .arg(EngineBridge::codeName(m_ringCode)));
    } else {
        setStateText(QStringLiteral("waiting for the preview ring"));
    }

    // The measured ring rate: the serial delta over the sample window (the engine's publish
    // sequence, so publishes this pane did not take still count and a 30 fps ring is not painted
    // at 60).
    const quint64 serial = m_serial.load(std::memory_order_relaxed);
    if (m_fpsClock.elapsed() >= 1000) {
        if (m_fpsSerial > 0 && serial >= m_fpsSerial) {
            m_measuredFps = double(serial - m_fpsSerial) * 1000.0
                            / double(m_fpsClock.elapsed());
        } else {
            m_measuredFps = 0.0;
        }
        m_fpsSerial = serial;
        m_fpsClock.restart();
    }

    reportCadence(now);

    // Stop the tick once the pane is off and the watchdog has nothing left to close. This is the
    // whole "idle when nothing is shown" rule: no 16 ms timer, no 1 Hz line, no FFI call.
    if (!m_active.load(std::memory_order_relaxed)) {
        bool leaseOpen = false;
        {
            QMutexLocker lock(&m_lease.mutex);
            leaseOpen = m_lease.token != 0;
        }
        if (!leaseOpen && m_releasePending == 0)
            m_tick.stop();
    }
}

void FilterPreviewItem::reportCadence(qint64 now)
{
    static const bool perfLog = qEnvironmentVariableIsSet("FERROUS_PERF_LOG");
    const quint32 paints = m_paintCount.load(std::memory_order_relaxed);
    const quint64 serial = m_serial.load(std::memory_order_relaxed);
    if (now - m_cadenceLogMs < 1000)
        return;

    const quint32 presents = paints - m_paintsAtLog;
    const quint32 asks = m_asksSinceLog;

    if (perfLog) {
        qInfo().noquote() << "[filter-ab] cadence | presents" << presents << "| ring frames"
                          << serial << (serial > m_serialAtLog ? "(advancing)" : "") << "| pane"
                          << (m_active.load(std::memory_order_relaxed) ? "open" : "closed")
                          << "| ring" << (m_ringEnabled ? "on" : "off") << "| path"
                          << (m_hasFrame ? "ring" : "none") << "| gen"
                          << m_ringGeneration.load(std::memory_order_relaxed) << "|"
                          << m_frameSize << "| fps" << m_measuredFps << "| asks" << asks
                          << "| acquire"
                          << EngineBridge::codeName(m_acquireCode.load(std::memory_order_relaxed))
                          << "| lease consumers" << m_ringConsumers;
    }

    // Acceptance canary: the pane keeps asking while the ring serial stands still across two 1 Hz
    // windows is the freeze FILTERS-AB's gates are about.
    if (perfLog && m_active.load(std::memory_order_relaxed) && m_ringEnabled && asks > 0
        && serial != 0 && serial == m_serialAtLog && now - m_lastStallWarnMs > 5000) {
        m_lastStallWarnMs = now;
        qWarning().noquote() << "[filter-ab] preview ring not advancing (" << serial
                             << ") while the A/B pane keeps asking";
    }

    m_paintsAtLog = paints;
    m_serialAtLog = serial;
    m_cadenceLogMs = now;
}

void FilterPreviewItem::setHasFrame(bool hasFrame)
{
    if (m_hasFrame == hasFrame)
        return;
    m_hasFrame = hasFrame;
    emit hasFrameChanged();
}

void FilterPreviewItem::setStateText(const QString &text)
{
    if (m_stateText == text)
        return;
    m_stateText = text;
    emit stateTextChanged();
}

void FilterPreviewItem::setFrameSize(const QSize &size)
{
    if (m_frameSize == size)
        return;
    m_frameSize = size;
    emit frameSizeChanged();
}

void FilterPreviewItem::noteAcquireFailure(qint32 code)
{
    m_acquireCode.store(code, std::memory_order_relaxed);
    // FERROUS_E_AGAIN is contention (every fence is leased at that instant), not an error: the pane
    // keeps the last picture and asks again next frame. Anything else is said once every few
    // seconds, never per frame.
    if (code == FERROUS_E_AGAIN)
        return;
    const qint64 now = steadyNowMs();
    if (now - m_lastStallWarnMs < 5000)
        return;
    m_lastStallWarnMs = now;
    qInfo().noquote() << "[filter-ab] acquire ->" << EngineBridge::codeName(code);
}

void FilterPreviewItem::noteLuidMismatch(qint64 engineLuid, qint64 qtLuid)
{
    if (m_luidMismatch.exchange(true, std::memory_order_relaxed))
        return;
    qWarning().noquote() << "[filter-ab] adapter mismatch: engine LUID"
                         << QString::number(engineLuid, 16) << "Qt LUID"
                         << QString::number(qtLuid, 16)
                         << "- the pane cannot sample this ring (the status line says why)";
}

void FilterPreviewItem::noteDeviceError(int hresult)
{
    if (m_deviceError.exchange(hresult, std::memory_order_relaxed) == hresult)
        return;
    qWarning().noquote() << "[filter-ab] shared-texture device call failed (0x"
                         << QString::number(quint32(hresult), 16) << ")";
}

void FilterPreviewItem::noteFrame(const FerrousSharedPreview &preview)
{
    m_serial.store(preview.serial, std::memory_order_relaxed);
    m_ringGeneration.store(preview.generation, std::memory_order_relaxed);
    m_frameWidth.store(preview.width, std::memory_order_relaxed);
    m_frameHeight.store(preview.height, std::memory_order_relaxed);
    m_lastFrameMs.store(steadyNowMs(), std::memory_order_relaxed);
    m_acquireCode.store(FERROUS_OK, std::memory_order_relaxed);
    m_luidMismatch.store(false, std::memory_order_relaxed);
    if (m_loggedGeneration != preview.generation) {
        m_loggedGeneration = preview.generation;
        qInfo().noquote() << "[filter-ab] preview frame" << preview.width << "x"
                          << preview.height << "BGRA8 gen" << preview.generation << "slot"
                          << preview.slot << "consumer" << preview.consumer_index << "/"
                          << preview.consumers << "signal" << preview.signal_value;
    }
}

QSGNode *FilterPreviewItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<FilterPreviewNode *>(oldNode);
    QQuickWindow *w = window();

    m_paintCount.fetch_add(1, std::memory_order_relaxed);
    m_framePainted = false;

    // A QSG wrapper belongs to the RHI of the window it was made for. KDDW floats a dock into a
    // new QQuickWindow; the old wrapper may never present again, so its lease is closed here before
    // the pointer is dropped (release before abandon).
    if (node && node->window() != w) {
        qInfo() << "[filter-ab] A/B pane window changed; releasing the open lease";
        node->releasePendingLease();
        node = nullptr;
    }

    if (!node) {
        node = new FilterPreviewNode(this, w);
        node->setBridge(m_bridge);
    }
    m_node = node;

    if (w && !m_connectedRenderSignals.exchange(true)) {
        // Direct connections: these run on the scene-graph render thread. The shared fence is
        // waited on before Qt records its draws and signalled from afterFrameEnd, after the frame
        // that sampled it was submitted.
        connect(w, &QQuickWindow::beforeRendering, this,
                [this, w] {
                    if (m_node && m_node->window() == w)
                        m_node->waitFrame();
                },
                Qt::DirectConnection);
        connect(w, &QQuickWindow::afterFrameEnd, this,
                [this, w] {
                    if (!m_node || m_node->window() != w)
                        return;
                    const bool painted = m_framePainted;
                    m_framePainted = false;
                    if (!painted)
                        return; // this present did not draw the picture: keep the open lease
                    m_node->finishFrame();
                },
                Qt::DirectConnection);
        connect(w, &QQuickWindow::sceneGraphInvalidated, this,
                [] { qInfo() << "[filter-ab] sceneGraphInvalidated"; }, Qt::DirectConnection);
        qInfo() << "[filter-ab] connected beforeRendering/afterFrameEnd/shutdown hooks";
    }

    // The bridge reported a generation this pane has not painted: clear first (see
    // setExpectedGeneration), so the old picture cannot be stretched into the new generation. The
    // acquire below is the re-open - it always returns the ring's newest publication, which is the
    // generation the bridge just reported.
    if (m_clearPicture.exchange(false, std::memory_order_relaxed)) {
        node->suspendPicture();
        m_gateMs = 0;
        m_ringGeneration.store(0, std::memory_order_relaxed);
    }

    const QRectF box(0.0, 0.0, width(), height());
    const bool active = m_active.load(std::memory_order_relaxed);
    if (!w || width() < 1.0 || height() < 1.0 || !active) {
        node->suspendPicture();
        return node;
    }

    EngineBridge *bridge = m_bridge;
    QRhi *rhi = w->rhi();
    if (bridge == nullptr || !bridge->previewSharedTargetResolved() || rhi == nullptr
        || rhi->backend() != QRhi::D3D11) {
        node->placePicture(box);
        return node;
    }

    QString error;
    if (!node->ensureDevice(w, &error)) {
        static bool warnedDevice = false;
        if (!warnedDevice) {
            warnedDevice = true;
            qWarning().noquote() << "[filter-ab] pane consumer unavailable:" << error;
        }
        node->placePicture(box);
        return node;
    }

    // The producing adapter is known from an earlier lease and is not ours: the shared texture and
    // fence cannot be opened here, and every acquire would take a lease this device cannot sign
    // free. Keep the last picture and say why.
    if (m_luidMismatch.load(std::memory_order_relaxed)) {
        node->placePicture(box);
        return node;
    }

    // One lease per painted frame, and never a second while one is open. The gate is also the
    // ring's publish rate: a present caused by another dock's animation must not take a lease the
    // ring will not have published a new frame for.
    const qint64 now = steadyNowMs();
    const int cadence = previewRingCadenceFps(m_measuredFps, kTargetFps);
    const qint64 interval = previewRingGapMs(cadence);
    if (!node->leaseHeld() && (m_gateMs == 0 || now - m_gateMs >= interval)) {
        FerrousSharedPreview preview{};
        const qint32 code =
            bridge->previewSharedAcquireTarget(QString::fromLatin1(kTargetName), &preview);
        if (code != FERROUS_OK) {
            noteAcquireFailure(code);
            node->placePicture(box);
            return node;
        }
        m_gateMs = now;

        // From here the lease is this pane's: every exit closes it out on the acquired fence.
        if (preview.generation == 0 || preview.texture_handle == nullptr
            || preview.fence_handle == nullptr) {
            node->abandonLease(preview);
            m_acquireCode.store(FERROUS_E_ENGINE, std::memory_order_relaxed);
            node->placePicture(box);
            return node;
        }
        if (!node->luidMatches(preview.adapter_luid)) {
            noteLuidMismatch(preview.adapter_luid, node->qtLuid());
            node->abandonLease(preview);
            node->suspendPicture();
            return node;
        }

        FilterPreviewNode::RingTexture *slot = node->ensureTexture(preview, w, rhi, &error);
        if (slot == nullptr) {
            qWarning().noquote() << "[filter-ab] slot import failed:" << error;
            noteAcquireFailure(FERROUS_E_ENGINE);
            node->abandonLease(preview);
            node->placePicture(box);
            return node;
        }

        node->beginFrame(preview, slot);
        noteFrame(preview);
        m_framePainted = true;
        node->placePicture(box);
        return node;
    }

    // No acquire this frame (rate gate, or a lease is still open): the last picture stays.
    m_framePainted = node->hasPicture();
    node->placePicture(box);
    return node;
}

void FilterPreviewItem::onNodeDestroyed(FilterPreviewNode *node)
{
    if (m_node == node)
        m_node = nullptr;
    // The lease gate is deliberately NOT touched here: ~FilterPreviewNode calls this before it
    // releases the CPU lease, and that release has to be the one that claims the gate.
}

void FilterPreviewItem::releaseResources()
{
    qInfo() << "[filter-ab] releaseResources";
    if (m_node) {
        m_node->destroyNow();
        delete m_node;
        m_node = nullptr;
    }
}
