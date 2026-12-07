#include "multiviewtextureitem.h"

#include "enginebridge.h"
#include "textureitem.h"

#include <QDebug>
#include <QMutexLocker>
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
// Helpers. The lease/fence bookkeeping is the pane's (textureitem.h: PreviewLease,
// claimPreviewLease, signalPreviewFenceFree); only the two mechanical bits the pane keeps private
// live here - opening a native D3D11 texture as a QSGTexture and naming the adapter.
// ---------------------------------------------------------------------------
namespace {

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
// QSG node: one root, one QSGSimpleTextureNode per geometry tile, all sampling the same ring
// texture. The geometry's `dest_rect` is already the clipped picture rect for both `contain` and
// `cover` (crates/ferrous-multiview/src/geometry.rs), so per-tile scissoring is not needed: each
// child carries its own rect and its own normalized source crop.
//
// The root owns the opened texture/fence/QSGTexture for the current lease, so N children cost one
// OpenSharedResource1, one OpenSharedFence and one import per (generation, ring slot, consumer) -
// exactly what the Preview pane pays for one picture.
// ---------------------------------------------------------------------------
class MultiviewTextureNode : public QSGNode
{
public:
    struct RingTexture
    {
        quint64 generation = 0;
        quint32 index = 0;
        // The engine hands every concurrent lessor its own fence on the same slot, so the cache is
        // keyed by the whole lease identity: (generation, slot, consumer).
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

    MultiviewTextureNode(MultiviewTextureItem *owner, QQuickWindow *window)
        : m_owner(owner)
        , m_window(window)
        , m_leaseGate(owner ? owner->leaseGate() : nullptr)
    {
    }

    ~MultiviewTextureNode() override
    {
        if (m_owner)
            m_owner->onNodeDestroyed(this);
        else
            // The item is gone, so its gate is gone with it: nothing left to claim against.
            m_leaseGate = nullptr;
        // The RHI may already be gone (releaseResources() did not run): detach without deleting
        // the QSGTextures, but still close the CPU lease so the engine is not held up.
        releasePendingLease();
        clearTextures(false);
        clearChildren();
    }

    QQuickWindow *window() const { return m_window; }
    bool leaseHeld() const { return m_leaseHeld; }
    bool hasPicture() const { return m_texture != nullptr; }

    void destroyNow()
    {
        releasePendingLease();
        clearTextures(true);
        clearChildren();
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
        qInfo().noquote() << "[multiview] grid consumer on Qt adapter LUID"
                          << QString::number(m_qtLuid, 16);
        return true;
    }

    qint64 qtLuid() const { return m_qtLuid; }
    bool luidMatches(qint64 engineLuid) const { return engineLuid == m_qtLuid; }

    // Stores this frame's placements (a copy: the item's list is guarded by its own mutex). The
    // child nodes are created here but attached in syncChildren, because a QSGSimpleTextureNode
    // must have a texture before it enters the tree (Qt asserts in setTexture and warns about the
    // scene-graph add).
    void setDraws(const QVector<MultiviewTileDraw> &draws)
    {
        m_draws = draws;
        const int count = int(m_draws.size());
        while (int(m_children.size()) < count) {
            auto *child = new QSGSimpleTextureNode;
            child->setOwnsTexture(false);
            child->setFiltering(QSGTexture::Linear);
            m_children.push_back(child);
        }
        while (int(m_children.size()) > count) {
            delete m_children.back(); // removes itself from the parent node, if attached
            m_children.pop_back();
        }
    }

    // Tier (b): the sheet's cell grid. Every tile samples its own cell, so a tile drawn into the
    // wrong cell is impossible; `0` cells means "the whole texture" (T0's uv, a one-tile grid).
    void setCellGrid(int columns, int rows)
    {
        m_cellColumns = qMax(0, columns);
        m_cellRows = qMax(0, rows);
    }

    // Places every tile. `visible` is the picture state: without a texture (or while the dock is
    // paused) the children leave the tree, which draws nothing - an empty node is not a
    // placeholder over a picture that does not exist.
    void syncChildren(qreal scaleX, qreal scaleY, bool visible)
    {
        const bool draw = visible && m_texture != nullptr && m_textureSize.isValid();
        const bool grid = draw && m_cellColumns > 0 && m_cellRows > 0
                          && m_textureSize.width() > 0 && m_textureSize.height() > 0;
        const qreal tileW = grid ? qreal(m_textureSize.width()) / m_cellColumns : 0.0;
        const qreal tileH = grid ? qreal(m_textureSize.height()) / m_cellRows : 0.0;
        for (size_t i = 0; i < m_children.size(); ++i) {
            QSGSimpleTextureNode *child = m_children[i];
            if (!draw) {
                if (child->parent() == this)
                    removeChildNode(child);
                continue;
            }
            const MultiviewTileDraw &draw2 = m_draws[int(i)];
            // The cell this tile's picture occupies in the sheet: the same arithmetic the engine's
            // `tile_cell` uses to place the compose (index % columns, index / columns).
            qreal u0 = draw2.uv.x();
            qreal v0 = draw2.uv.y();
            qreal du = draw2.uv.width();
            qreal dv = draw2.uv.height();
            if (grid) {
                const int cell = int(i);
                const qreal cx = qreal(cell % m_cellColumns) * tileW;
                const qreal cy = qreal(cell / m_cellColumns) * tileH;
                u0 = (cx + u0 * tileW) / m_textureSize.width();
                v0 = (cy + v0 * tileH) / m_textureSize.height();
                du = du * tileW / m_textureSize.width();
                dv = dv * tileH / m_textureSize.height();
            }
            // `setSourceRect` is in *texture pixels* (QSGSimpleTextureNode converts it with
            // QSGTexture::convertToNormalizedSourceRect), so the (cell-remapped) normalized uv is
            // scaled by the slot's size here.
            child->setSourceRect(QRectF(u0 * m_textureSize.width(),
                                        v0 * m_textureSize.height(),
                                        du * m_textureSize.width(),
                                        dv * m_textureSize.height()));
            child->setRect(QRectF(draw2.dest.x() * scaleX, draw2.dest.y() * scaleY,
                                  draw2.dest.width() * scaleX, draw2.dest.height() * scaleY));
            if (child->texture() != m_texture)
                child->setTexture(m_texture);
            if (child->parent() != this)
                appendChildNode(child);
        }
    }

    RingTexture *ensureTexture(const FerrousSharedPreview &preview, QQuickWindow *window, QRhi *rhi,
                               QString *error)
    {
        const QSize size(int(preview.width), int(preview.height));
        if (size.width() <= 0 || size.height() <= 0) {
            *error = QStringLiteral("program preview has an empty size");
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
            // Retire the previous generation's opened resources for a few frames: the GPU may
            // still be sampling the last submitted frame.
            if (!m_textures.empty()) {
                m_retired.push_back({std::move(m_textures), 0});
                m_textures.clear();
            }
            m_generation = preview.generation;
            qInfo().noquote() << "[multiview] program ring generation ->" << preview.generation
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

        m_texture = slot->qsg;
        m_textureSize = slot->size;
        m_generationPainted = preview.generation;

        m_leaseRecorded = false;
        if (m_leaseGate) {
            QMutexLocker lock(&m_leaseGate->mutex);
            // Never overwrite a lease another wrapper recorded. On a dock float the old node's
            // entry can still be open while this node takes its first lease (the old window has
            // not presented its last frame yet); that lease is closed by its own owner, and
            // overwriting the entry would let one of the two release the other's generation.
            if (m_leaseGate->token == 0) {
                m_leaseGate->generation = preview.generation;
                m_leaseGate->sinceMs = steadyNowMs();
                m_leaseGate->fenceHandle = reinterpret_cast<quintptr>(preview.fence_handle);
                m_leaseGate->freeValue = preview.free_value;
                m_leaseGate->consumerIndex = preview.consumer_index;
                m_leaseGate->adapterLuid = preview.adapter_luid;
                m_leaseGate->paintsAtAcquire = m_owner ? m_owner->paintCount() : 0;
                // Always the sync: this lease is sampled by the frame being synced, so the pane's
                // "no draw referenced the texture" proof (a paint count that did not move) does
                // not apply here. The watchdog only steps in when no present comes at all.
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
            qWarning().noquote() << "[multiview] ID3D11DeviceContext4::Wait failed (0x"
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

    // Release before abandon: the wrapper this node belongs to will not present again (a dock
    // float into a new window, a scene-graph reset, destruction), so the lease must be closed here
    // - the engine refuses every later acquire of a generation while one of its leases is held.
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
                    << "[multiview] could not open the acquired fence to sign it free (0x"
                    << QString::number(quint32(hr), 16) << ")";
            }
        }
        if (m_bridge)
            m_bridge->previewSharedRelease(preview.generation);
    }

    void setBridge(EngineBridge *bridge) { m_bridge = bridge; }

private:
    // Exactly one side may release a generation lease (the engine's release is generation-scoped,
    // so a second release frees another consumer's lease). Claiming goes through the item's gate;
    // whoever loses only signals the fence, which is still exactly once. A lease this node never
    // recorded (the gate was still open for the previous wrapper, see beginFrame) is nobody else's
    // to claim, so it releases here.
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
        RingTexture *slot = findTexture(m_pendingGeneration, m_pendingSlotIndex,
                                        m_pendingConsumer);
        // The engine publishes free_value = signal_value + 1, so this Signal moves the slot's
        // fence past the value we waited on. The lastSignalled guard only suppresses a duplicate
        // afterFrameEnd for the same lease; it is not suppressing a redundant equal-value signal.
        if (m_context4 && (!slot || m_pendingFree > slot->lastSignalled)) {
            const HRESULT hr = m_context4->Signal(m_pendingFence.Get(), m_pendingFree);
            if (FAILED(hr)) {
                qWarning().noquote() << "[multiview] slot Signal failed (0x"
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

    void clearChildren()
    {
        for (QSGSimpleTextureNode *child : m_children)
            delete child;
        m_children.clear();
    }

    void clearTextures(bool deleteTextures)
    {
        // Detach the children first: they are what makes a wrapper be sampled, and
        // QSGSimpleTextureNode::setTexture asserts on null. Nothing re-binds an old wrapper after
        // this point, so the delete below is safe once the frame that drew it has been submitted.
        for (QSGSimpleTextureNode *child : m_children) {
            if (child->parent() == this)
                removeChildNode(child);
        }
        m_texture = nullptr;
        m_textureSize = QSize();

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
    }

    QPointer<MultiviewTextureItem> m_owner;
    QQuickWindow *m_window = nullptr;
    // The item's lease gate (see textureitem.h). Cleared if the item is gone.
    PreviewLease *m_leaseGate = nullptr;
    // Lease serial: a gate entry can never be confused with a later lease of the same generation.
    quint64 m_leaseTokenSeed = 0;
    // Whether this node's lease is the one the item's gate currently records (see beginFrame).
    bool m_leaseRecorded = false;
    EngineBridge *m_bridge = nullptr;

    QVector<MultiviewTileDraw> m_draws;
    std::vector<QSGSimpleTextureNode *> m_children;
    // The sheet's cell grid (tier (b)); 0 = the whole texture is one tile (T0's uv).
    int m_cellColumns = 0;
    int m_cellRows = 0;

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
    QSGTexture *m_texture = nullptr;
    // The slot's pixel size: setSourceRect is in texture pixels.
    QSize m_textureSize;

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
// MultiviewTextureItem
// ---------------------------------------------------------------------------

MultiviewTextureItem::MultiviewTextureItem(EngineBridge *bridge, QQuickItem *parent)
    : QQuickItem(parent)
    , m_bridge(bridge)
{
    setFlag(ItemHasContents, true);
    m_tick.setInterval(16);
    m_tick.setTimerType(Qt::PreciseTimer);
    m_fpsClock.start();
    connect(&m_tick, &QTimer::timeout, this, &MultiviewTextureItem::onTick);

    connect(this, &QQuickItem::visibleChanged, this, [this] {
        // A closed dock, another tab, a hidden panel: withdraw in the same event-loop turn the
        // visibility changed, not on the next tick.
        refreshActivity();
        if (!isVisible()) {
            cancelPreviewFrame(this);
            update();
        }
    });

    connect(this, &QQuickItem::windowChanged, this, [this](QQuickWindow *window) {
        m_connectedRenderSignals.store(false);
        if (m_filteredWindow != nullptr)
            m_filteredWindow->removeEventFilter(this);
        m_filteredWindow = window;
        if (window) {
            // Minimising does not change the item's own `visible`; the window's visibility is the
            // only signal for it. One connection per window: the lambda is scoped to this item.
            connect(window, &QQuickWindow::visibilityChanged, this,
                    [this] { refreshActivity(); });
            // Expose is the platform's "can draw again" transition and has no signal.
            window->installEventFilter(this);
        }
        // The item may be created while the dock is already open: settle one turn later, when the
        // dock's own visibility and the window exist.
        scheduleActivityCheck();
        update();
    });

    // Construction happens inside the dock's completion; the dock may still be hidden. The first
    // check runs from the event loop (never synchronously: KDDW re-parents the guest item in the
    // same turn, and arming the ring from inside construction is what the pane's note warns
    // about).
    scheduleActivityCheck();

    if (m_bridge != nullptr) {
        // The dock can be open before the engine finishes starting: `ready` is what makes the ring
        // requestable, and the status poll is the only signal for it. No timer of our own.
        connect(m_bridge, &EngineBridge::statusChanged, this, [this] { refreshActivity(); });
        // The shell's one exposure signal (AUDIT-PREVIEW C5): withdraw the owner bit while the main
        // window cannot show the grid, re-join on the transition.
        connect(m_bridge, &EngineBridge::previewExposureChanged, this,
                [this] { refreshActivity(); });
    }

    if (QQuickWindow *window = this->window()) {
        m_filteredWindow = window;
        window->installEventFilter(this);
    }
}

MultiviewTextureItem::~MultiviewTextureItem()
{
    m_tick.stop();
    cancelPreviewFrame(this);
    // The node is owned by the scene graph and destroyed on the render thread;
    // releaseResources() is the normal deletion point.
}

void MultiviewTextureItem::scheduleActivityCheck()
{
    QMetaObject::invokeMethod(this, [this] { refreshActivity(); }, Qt::QueuedConnection);
}

void MultiviewTextureItem::setTiles(const QVariantList &tiles)
{
    if (m_tiles == tiles)
        return;
    m_tiles = tiles;
    rebuildDraws();
    refreshActivity();
    update();
    emit tilesChanged();
}

void MultiviewTextureItem::setSheetWidth(int width)
{
    if (m_sheetWidth == width)
        return;
    m_sheetWidth = width;
    update();
    emit sheetSizeChanged();
}

void MultiviewTextureItem::setSheetHeight(int height)
{
    if (m_sheetHeight == height)
        return;
    m_sheetHeight = height;
    update();
    emit sheetSizeChanged();
}

void MultiviewTextureItem::setTileSheet(bool on)
{
    if (m_tileSheet == on)
        return;
    m_tileSheet = on;
    if (!on) {
        // Withdraw the sheet request here (the tick only sees the mode it is in, and a stale
        // request would keep the engine composing a ring nothing draws).
        if (m_sheetEnabled && m_bridge != nullptr)
            QMetaObject::invokeMethod(m_bridge, "multiviewSheetDisable", Qt::DirectConnection);
        m_sheetEnabled = false;
        m_tileSheetLive.store(false, std::memory_order_relaxed);
    }
    // The picture changes source (sheet vs programme canvas): drop the old lease so the next sync
    // takes one from the ring the mode needs.
    cancelPreviewFrame(this);
    refreshActivity();
    update();
    emit tileSheetChanged();
}

void MultiviewTextureItem::setTileColumns(int columns)
{
    if (m_tileColumns == columns)
        return;
    m_tileColumns = columns;
    update();
    emit tileGridChanged();
}

void MultiviewTextureItem::setTileRows(int rows)
{
    if (m_tileRows == rows)
        return;
    m_tileRows = rows;
    update();
    emit tileGridChanged();
}

void MultiviewTextureItem::geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry)
{
    QQuickItem::geometryChange(newGeometry, oldGeometry);
    if (newGeometry.size() != oldGeometry.size())
        update();
}

// The geometry rows carry destX/destY/destWidth/destHeight (the geometry's `dest_rect`, already
// clipped to the tile for `cover`) and u0..v1 (its `uv`). They are the same numbers
// `ferrous_multiview_sheet_json` returns for the same config and sheet: sheet.rs re-projects the
// geometry and its tests pin the equality. Nothing is derived here.
void MultiviewTextureItem::rebuildDraws()
{
    QVector<MultiviewTileDraw> draws;
    draws.reserve(m_tiles.size());
    for (const QVariant &value : m_tiles) {
        const QVariantMap row = value.toMap();
        const qreal x = row.value(QStringLiteral("destX")).toDouble();
        const qreal y = row.value(QStringLiteral("destY")).toDouble();
        const qreal w = row.value(QStringLiteral("destWidth")).toDouble();
        const qreal h = row.value(QStringLiteral("destHeight")).toDouble();
        const qreal u0 = row.value(QStringLiteral("u0")).toDouble();
        const qreal v0 = row.value(QStringLiteral("v0")).toDouble();
        const QVariant u1Value = row.value(QStringLiteral("u1"));
        const QVariant v1Value = row.value(QStringLiteral("v1"));
        const qreal u1 = u1Value.isValid() ? u1Value.toDouble() : 1.0;
        const qreal v1 = v1Value.isValid() ? v1Value.toDouble() : 1.0;
        if (w <= 0.0 || h <= 0.0 || u1 <= u0 || v1 <= v0)
            continue;
        MultiviewTileDraw draw;
        draw.dest = QRectF(x, y, w, h);
        draw.uv = QRectF(u0, v0, u1 - u0, v1 - v0);
        draws.append(draw);
    }
    QMutexLocker lock(&m_drawMutex);
    m_draws = draws;
}

bool MultiviewTextureItem::shouldBeActive() const
{
    if (m_draws.isEmpty())
        return false;
    if (m_bridge == nullptr || !m_bridge->running() || !m_bridge->ready())
        return false;
    // The shell's one exposure signal (AUDIT-PREVIEW C5): the main window is not on screen, so
    // nothing this dock samples can be shown. The item's own window is checked too, which is the
    // same window while the dock is docked and the float window when it floats.
    if (!m_bridge->previewExposed())
        return false;
    QQuickWindow *w = window();
    if (w == nullptr || !w->isVisible())
        return false;
    if (w->visibility() == QWindow::Minimized || w->visibility() == QWindow::Hidden)
        return false;
    if (!w->isExposed())
        return false;
    // Effective visibility: a closed dock, a dock tab that is not current, a collapsed parent.
    return isVisible();
}

bool MultiviewTextureItem::eventFilter(QObject *watched, QEvent *event)
{
    if (event->type() == QEvent::Expose && watched == window())
        refreshActivity();
    return QQuickItem::eventFilter(watched, event);
}

void MultiviewTextureItem::refreshActivity()
{
    const bool want = shouldBeActive();
    if (want == m_active.load(std::memory_order_relaxed))
        return;
    setActive(want);
}

void MultiviewTextureItem::setActive(bool active)
{
    if (!active) {
        m_active.store(false, std::memory_order_relaxed);
        if (m_ringEnabled && m_bridge != nullptr) {
            m_bridge->previewSharedDisableMultiview();
            m_ringEnabled = false;
            m_ringConsumers = 0;
        }
        if (m_sheetEnabled && m_bridge != nullptr) {
            QMetaObject::invokeMethod(m_bridge, "multiviewSheetDisable", Qt::DirectConnection);
            m_sheetEnabled = false;
        }
        m_tileSheetLive.store(false, std::memory_order_relaxed);
        m_enableFallbackAllowed = true;
        m_reenableAttempts = 0;
        m_lastReenableMs = 0;
        m_enableAtMs = 0;
        m_luidMismatch.store(false, std::memory_order_relaxed);
        cancelPreviewFrame(this);
        setHasFrame(false);
        // One line per withdraw, with the required closed state, then the tick stops (below) as
        // soon as the watchdog has nothing left to close. Nothing here runs while the dock is
        // closed. Forced past the 1 Hz throttle: the evidence run wants the closed row even if
        // the dock closes a moment after the last open row.
        m_cadenceLogMs = 0;
        reportCadence(steadyNowMs(), "closed");
        setStateText(QStringLiteral("dock hidden"));
        if (m_bridge != nullptr) {
            qInfo().noquote() << "[multiview] grid withdrawn | owners"
                              << m_bridge->programRingOwnerCount();
        }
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
    m_enableFallbackAllowed = true;
    m_reenableAttempts = 0;
    m_lastReenableMs = 0;
    m_asksSinceLog = 0;
    m_asksAtLog = 0;
    m_paintsAtLog = m_paintCount.load(std::memory_order_relaxed);
    m_cadenceLogMs = 0;
    if (!m_tick.isActive())
        m_tick.start();
    // Tier (b) draws the grid's own sheet ring; joining the programme ring as well would make the
    // programme compose at the base size for nothing (`any_shared_wanted` -> `force_base`, the trap
    // MULTIVIEW-DESIGN §1.2 records). So the item owns exactly one of the two rings at a time, and
    // only falls back to T0's programme ring when the sheet cannot be served at all.
    if (!m_tileSheet || !bridgeHasTileSheet()) {
        ensureRing(steadyNowMs());
    } else {
        ensureSheet(steadyNowMs());
        if (!m_sheetEnabled && !codeIsRetryable(m_sheetCode)) {
            ensureRing(steadyNowMs());
        } else if (m_ringEnabled) {
            m_bridge->previewSharedDisableMultiview();
            m_ringEnabled = false;
            m_ringConsumers = 0;
        }
    }
    qInfo().noquote() << "[multiview] grid active | tiles" << m_draws.size() << "| ring"
                      << (m_ringEnabled ? "on" : EngineBridge::codeName(m_ringCode))
                      << "| sheet"
                      << (m_tileSheet ? (m_sheetEnabled ? "on" : EngineBridge::codeName(m_sheetCode))
                                      : QStringLiteral("off"))
                      << "| owners" << m_bridge->programRingOwnerCount();
    requestPreviewFrame(this, 0);
    update();
}

// Joins (or re-joins) the program ring. The owner bit and the consumer arithmetic live in
// EngineBridge: a first owner enables the ring, a join raises its fence count by this dock's one
// lease, and no join ever lowers it.
void MultiviewTextureItem::ensureRing(qint64 now)
{
    if (m_bridge == nullptr)
        return;
    const qint32 code = m_bridge->previewSharedEnableMultiview();
    m_ringCode = code;
    const bool enabled = code == FERROUS_OK || codeIsRetryable(code);
    m_ringEnabled = enabled;
    m_ringConsumers = EngineBridge::ringConsumersFor(EngineBridge::MultiviewRing,
                                                     EngineBridge::kMultiviewConsumers);
    if (enabled) {
        m_enableAtMs = now;
        if (code == FERROUS_OK)
            m_enableFallbackAllowed = true;
    }
    // A definitive refusal is the engine saying the renderer cannot publish a shared canvas.
    // The schematic stays and the chip says why; the retry does not run until the dock is
    // reopened, so a CPU-compositor machine does not call into the FFI every tick.
    if (!enabled)
        qInfo().noquote() << "[multiview] program ring unavailable ->"
                          << EngineBridge::codeName(code);
}

// Tier (b): asks the bridge to apply its grid request and open the tile sheet. The request itself
// (which scene each tile shows, the tile size, the rate) belongs to the bridge, which owns the
// config; this item only says "the dock is on screen and wants the sheet". Both calls are looked up
// by name so a bridge without the surface compiles and simply keeps T0.
void MultiviewTextureItem::ensureSheet(qint64 now)
{
    if (m_bridge == nullptr || !bridgeHasTileSheet())
        return;
    QVariantMap result;
    const bool called = QMetaObject::invokeMethod(m_bridge, "multiviewSheetEnable",
                                                  Qt::DirectConnection,
                                                  Q_RETURN_ARG(QVariantMap, result));
    if (!called) {
        m_sheetCode = FERROUS_E_UNSUPPORTED;
        m_sheetEnabled = false;
        return;
    }
    m_sheetCode = qint32(result.value(QStringLiteral("code"), FERROUS_E_ENGINE).toInt());
    m_sheetEnabled = m_sheetCode == FERROUS_OK || codeIsRetryable(m_sheetCode);
    if (m_sheetEnabled) {
        m_enableAtMs = now;
        m_enableFallbackAllowed = true;
    } else {
        qInfo().noquote() << "[multiview] tile sheet unavailable ->"
                          << EngineBridge::codeName(m_sheetCode)
                          << (result.value(QStringLiteral("reason")).toString().isEmpty()
                                  ? QString()
                                  : QStringLiteral("(%1)")
                                        .arg(result.value(QStringLiteral("reason")).toString()));
    }
}

// Whether the bridge can serve a tile sheet at all. A missing surface is one lookup per sync, not
// one per tile: `indexOfMethod` is a string compare over the class's metaobject.
bool MultiviewTextureItem::bridgeHasTileSheet() const
{
    if (m_bridge == nullptr)
        return false;
    return m_bridge->metaObject()->indexOfMethod("multiviewSheetAcquire()") >= 0;
}

// The one acquire the sync takes. Tier (b) first (the sheet), T0's programme ring as the fallback:
// an engine/bridge that cannot serve a sheet still draws the programme in every tile, which is
// honest (the panel labels it), instead of showing nothing.
qint32 MultiviewTextureItem::acquireFrame(FerrousSharedPreview *out)
{
    if (m_tileSheet && m_bridge != nullptr && bridgeHasTileSheet()) {
        QVariantMap map;
        const bool called = QMetaObject::invokeMethod(m_bridge, "multiviewSheetAcquire",
                                                      Qt::DirectConnection,
                                                      Q_RETURN_ARG(QVariantMap, map));
        if (called) {
            const qint32 code = qint32(map.value(QStringLiteral("code"), FERROUS_E_ENGINE).toInt());
            if (code == FERROUS_OK) {
                FerrousSharedPreview preview{};
                preview.struct_size = static_cast<uint32_t>(sizeof(FerrousSharedPreview));
                preview.width = map.value(QStringLiteral("width")).toUInt();
                preview.height = map.value(QStringLiteral("height")).toUInt();
                preview.format = map.value(QStringLiteral("format")).toUInt();
                preview.ring_size = map.value(QStringLiteral("ringSize")).toUInt();
                preview.consumer_index = map.value(QStringLiteral("consumerIndex")).toUInt();
                preview.consumers = map.value(QStringLiteral("consumers")).toUInt();
                preview.slot = map.value(QStringLiteral("slot")).toUInt();
                preview.generation = map.value(QStringLiteral("generation")).toULongLong();
                preview.texture_handle = reinterpret_cast<void *>(
                    map.value(QStringLiteral("textureHandle")).toULongLong());
                preview.fence_handle = reinterpret_cast<void *>(
                    map.value(QStringLiteral("fenceHandle")).toULongLong());
                preview.adapter_luid = map.value(QStringLiteral("adapterLuid")).toLongLong();
                preview.signal_value = map.value(QStringLiteral("signalValue")).toULongLong();
                preview.free_value = map.value(QStringLiteral("freeValue")).toULongLong();
                preview.serial = map.value(QStringLiteral("serial")).toULongLong();
                *out = preview;
                m_tileSheetLive.store(true, std::memory_order_relaxed);
                return FERROUS_OK;
            }
            // The sheet's own code: E_AGAIN is "not published yet", and the caller keeps the last
            // picture. Only a definitive refusal falls back to T0, so a sheet that is merely
            // waiting is not replaced by the programme picture for a frame.
            if (code != FERROUS_E_AGAIN && code != FERROUS_E_BUSY)
                m_tileSheetLive.store(false, std::memory_order_relaxed);
            return code;
        }
    }
    return m_bridge != nullptr ? m_bridge->previewSharedAcquire(out) : FERROUS_E_ENGINE;
}

void MultiviewTextureItem::onTick()
{
    const qint64 now = steadyNowMs();

    // A release taken over from the render thread whose bounded release ran into the engine
    // mutex deadline. The fence was already raised, so only the engine's lease count is
    // outstanding: retry without waiting.
    if (m_releasePending != 0) {
        if (m_bridge == nullptr
            || m_bridge->previewSharedReleaseBounded(m_releasePending, 0) != FERROUS_E_BUSY)
            m_releasePending = 0;
    }

    // The abandoned-lease watchdog (docs/wip/perf/AUDIT-PREVIEW.md C1/C2, textureitem.h
    // `PreviewLease`). A lease normally lives one painted frame; one that no present closed means
    // the wrapper cannot present any more (a hidden dock, a float, a minimised window, a stopped
    // render thread). Signal the slot free before releasing: a lease released without its free
    // value leaves the producer staging a GPU wait on that slot forever, and the frame carrying
    // the wait plus every frame behind it never finishes.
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
                qWarning().noquote() << "[multiview] abandoned lease: could not signal the slot "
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
                    << "[multiview] lease held for" << (now - stale.sinceMs)
                    << "ms with no present; released gen" << stale.generation
                    << "and signalled the slot free | value" << stale.freeValue;
            }
        }
    }

    // Open, visible, tiles, engine up: otherwise withdraw. Re-checked here so a window that was
    // minimised without a visibility signal cannot keep the ring.
    refreshActivity();

    if (m_active.load(std::memory_order_relaxed)) {
        // A ring the engine was not ready for yet (startup, a settings apply) is retried on the
        // tick, bounded, and never on a closed dock. The item must also be holding the *right* ring
        // for its mode: a `tileSheet` toggle while the dock is open switches from T0's programme
        // ring to the sheet (or back) here, so the two are never held at once.
        const bool wantSheet = m_tileSheet && bridgeHasTileSheet();
        const bool ringReady = wantSheet ? m_sheetEnabled : m_ringEnabled;
        if (!ringReady && m_enableFallbackAllowed
            && (m_lastReenableMs == 0 || now - m_lastReenableMs > 1000)) {
            m_lastReenableMs = now;
            if (wantSheet) {
                ensureSheet(now);
                if (!m_sheetEnabled && !codeIsRetryable(m_sheetCode)) {
                    // The sheet is not available on this engine/adapter: T0's ring is the picture.
                    ensureRing(now);
                } else if (m_sheetEnabled && m_ringEnabled) {
                    m_bridge->previewSharedDisableMultiview();
                    m_ringEnabled = false;
                    m_ringConsumers = 0;
                }
            } else if (m_sheetEnabled) {
                QMetaObject::invokeMethod(m_bridge, "multiviewSheetDisable", Qt::DirectConnection);
                m_sheetEnabled = false;
                ensureRing(now);
            } else {
                ensureRing(now);
            }
        }
        // Stall recovery: two attempts, 5 s apart, only while the dock is asking for frames. When
        // another owner draws this ring its own recovery rebuilds the generation for everyone, so
        // this only re-joins; when the grid is the only owner it forces a fresh generation the
        // way the pane and the projector controllers do.
        const quint64 serial = m_serial.load(std::memory_order_relaxed);
        const qint64 last = m_lastFrameMs.load(std::memory_order_relaxed);
        const qint64 reference = std::max(m_enableAtMs, last);
        if ((m_ringEnabled || m_sheetEnabled) && reference > 0 && now - reference > 4000
            && m_reenableAttempts < 2
            && (m_lastReenableMs == 0 || now - m_lastReenableMs > 5000)) {
            ++m_reenableAttempts;
            m_lastReenableMs = now;
            if (m_sheetEnabled) {
                // The sheet is its own ring with one owner: re-request it (the bridge rebuilds the
                // generation, which is the sheet's equivalent of the pane's stall recovery).
                QMetaObject::invokeMethod(m_bridge, "multiviewSheetDisable", Qt::DirectConnection);
                m_sheetEnabled = false;
                ensureSheet(now);
            } else if (m_bridge->programRingOwnerCount() > 1) {
                ensureRing(now);
            } else {
                m_bridge->previewSharedDisableMultiview();
                m_ringEnabled = false;
                ensureRing(now);
            }
            qInfo().noquote() << "[multiview] ring stalled (serial" << serial
                              << "); re-requested (attempt" << m_reenableAttempts << ") ->"
                              << EngineBridge::codeName(m_sheetEnabled ? m_sheetCode : m_ringCode);
        }

        const int cadence = previewRingCadenceFps(m_measuredFps, programRingFps());
        const int intervalMs =
            int(std::min<qint64>(previewRingGapMs(cadence), kPreviewIdleHeartbeatMs));
        ++m_asksSinceLog;
        requestPreviewFrame(this, intervalMs);
    }

    // A picture is live while the last lease is fresh. A GPU rebuild keeps the last frame's
    // picture on screen for its recovery window (the pane's 5 s rule) instead of blanking the
    // grid and repainting the schematic for the duration of the rebuild.
    const bool recovering = m_bridge != nullptr && m_bridge->gpuRecovering();
    const qint64 lastFrame = m_lastFrameMs.load(std::memory_order_relaxed);
    const bool live = m_active.load(std::memory_order_relaxed) && lastFrame > 0
                      && (now - lastFrame) < (recovering ? 5000 : 1500);
    setHasFrame(live);

    if (live) {
        setStateText(m_tileSheetLive.load(std::memory_order_relaxed)
                         ? QStringLiteral("live tile sheet")
                         : (m_tileSheet ? QStringLiteral("live programme (no tile sheet)")
                                        : QStringLiteral("live program ring")));
    } else if (m_luidMismatch.load(std::memory_order_relaxed)) {
        setStateText(QStringLiteral("adapter mismatch"));
    } else if (m_deviceError.load(std::memory_order_relaxed) != 0) {
        setStateText(QStringLiteral("device error"));
    } else if (m_tileSheet && bridgeHasTileSheet() && !m_sheetEnabled) {
        setStateText(codeIsRetryable(m_sheetCode)
                         ? QStringLiteral("waiting for the tile sheet")
                         : QStringLiteral("tile sheet unavailable (%1)")
                               .arg(EngineBridge::codeName(m_sheetCode)));
    } else if (!m_ringEnabled) {
        setStateText(QStringLiteral("program ring unavailable (%1)")
                         .arg(EngineBridge::codeName(m_ringCode)));
    } else {
        setStateText(QStringLiteral("waiting for the program ring"));
    }

    // The measured ring rate: the serial delta over the sample window (the engine's publish
    // sequence, so publishes this dock did not take still count and a 30 fps ring is not painted
    // at 60). Read from the acquire path, not from a second timer.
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

    reportCadence(now, m_active.load(std::memory_order_relaxed) ? "open" : "closed");

    // Stop the tick once the dock is closed and the watchdog has nothing left to close. This is
    // the whole "idle when nothing is shown" rule: no 16 ms timer, no 1 Hz line, no FFI call.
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

void MultiviewTextureItem::reportCadence(qint64 now, const char *dockState)
{
    static const bool perfLog = qEnvironmentVariableIsSet("FERROUS_PERF_LOG");
    const quint32 paints = m_paintCount.load(std::memory_order_relaxed);
    const quint64 serial = m_serial.load(std::memory_order_relaxed);
    if (now - m_cadenceLogMs < 1000)
        return;

    int tiles = 0;
    {
        QMutexLocker lock(&m_drawMutex);
        tiles = int(m_draws.size());
    }
    const quint32 presents = paints - m_paintsAtLog;
    const quint32 asks = m_asksSinceLog - m_asksAtLog;

    if (perfLog) {
        qInfo().noquote() << "[multiview] cadence | tiles" << tiles << "| presents" << presents
                          << "| ring frames" << serial
                          << (serial > m_serialAtLog ? "(advancing)" : "")
                          << "| dock" << dockState
                          << "| ring" << (m_ringEnabled ? "on" : "off")
                          << "| sheet"
                          << (m_tileSheet ? (m_sheetEnabled ? "on" : "off") : "n/a")
                          << "| path"
                          << (m_tileSheetLive.load(std::memory_order_relaxed)
                                  ? "sheet"
                                  : (m_hasFrame ? "ring" : "none"))
                          << "| gen" << m_generation.load(std::memory_order_relaxed)
                          << "| fps" << m_measuredFps << "| asks" << asks
                          << "| acquire"
                          << EngineBridge::codeName(m_acquireCode.load(std::memory_order_relaxed))
                          << "| lease consumers" << m_ringConsumers;
    }

    // Acceptance canary: the grid keeps asking while the ring serial stands still across two 1 Hz
    // windows is the freeze this design's gate is about (MULTIVIEW-DESIGN.md §5.3 "ring frames
    // advancing").
    if (perfLog && m_active.load(std::memory_order_relaxed) && m_ringEnabled && asks > 0
        && serial != 0 && serial == m_serialAtLog && now - m_lastStallWarnMs > 5000) {
        m_lastStallWarnMs = now;
        qWarning().noquote() << "[multiview] preview ring not advancing (" << serial
                             << ") while the grid keeps asking";
    }

    m_asksAtLog = m_asksSinceLog;
    m_paintsAtLog = paints;
    m_serialAtLog = serial;
    m_cadenceLogMs = now;
}

void MultiviewTextureItem::setHasFrame(bool hasFrame)
{
    if (m_hasFrame == hasFrame)
        return;
    m_hasFrame = hasFrame;
    emit hasFrameChanged();
}

void MultiviewTextureItem::setStateText(const QString &text)
{
    if (m_stateText == text)
        return;
    m_stateText = text;
    emit stateTextChanged();
}

void MultiviewTextureItem::noteAcquireFailure(qint32 code)
{
    m_acquireCode.store(code, std::memory_order_relaxed);
    // FERROUS_E_AGAIN is contention (every fence is leased at that instant), not an error: the
    // dock keeps the last picture and asks again next frame. Anything else is said once every
    // few seconds, never per frame.
    if (code == FERROUS_E_AGAIN)
        return;
    const qint64 now = steadyNowMs();
    if (now - m_lastStallWarnMs < 5000)
        return;
    m_lastStallWarnMs = now;
    qInfo().noquote() << "[multiview] acquire ->" << EngineBridge::codeName(code);
}

void MultiviewTextureItem::noteLuidMismatch(qint64 engineLuid, qint64 qtLuid)
{
    if (m_luidMismatch.exchange(true, std::memory_order_relaxed))
        return;
    qWarning().noquote() << "[multiview] adapter mismatch: engine LUID"
                         << QString::number(engineLuid, 16) << "Qt LUID"
                         << QString::number(qtLuid, 16)
                         << "- the grid keeps the schematic (the ring cannot be sampled here)";
}

void MultiviewTextureItem::noteDeviceError(int hresult)
{
    if (m_deviceError.exchange(hresult, std::memory_order_relaxed) == hresult)
        return;
    qWarning().noquote() << "[multiview] shared-texture device call failed (0x"
                         << QString::number(quint32(hresult), 16) << ")";
}

void MultiviewTextureItem::noteFrame(const FerrousSharedPreview &preview)
{
    m_serial.store(preview.serial, std::memory_order_relaxed);
    m_generation.store(preview.generation, std::memory_order_relaxed);
    m_lastFrameMs.store(steadyNowMs(), std::memory_order_relaxed);
    m_acquireCode.store(FERROUS_OK, std::memory_order_relaxed);
    m_luidMismatch.store(false, std::memory_order_relaxed);
    if (m_loggedGeneration != preview.generation) {
        m_loggedGeneration = preview.generation;
        qInfo().noquote() << "[multiview] program frame" << preview.width << "x" << preview.height
                          << "BGRA8 gen" << preview.generation << "slot" << preview.slot
                          << "consumer" << preview.consumer_index << "/" << preview.consumers
                          << "signal" << preview.signal_value;
    }
}

QSGNode *MultiviewTextureItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<MultiviewTextureNode *>(oldNode);
    QQuickWindow *w = window();

    m_paintCount.fetch_add(1, std::memory_order_relaxed);
    m_framePainted = false;

    // A QSG wrapper belongs to the RHI of the window it was made for. KDDW floats a dock into a
    // new QQuickWindow; the old wrapper may never present again, so its lease is closed here
    // before the pointer is dropped (release before abandon).
    if (node && node->window() != w) {
        qInfo() << "[multiview] grid window changed; releasing the open lease";
        node->releasePendingLease();
        node = nullptr;
    }

    if (!node) {
        node = new MultiviewTextureNode(this, w);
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
                        return; // this present did not draw the grid: keep the open lease
                    m_node->finishFrame();
                },
                Qt::DirectConnection);
        connect(w, &QQuickWindow::sceneGraphInvalidated, this,
                [] { qInfo() << "[multiview] sceneGraphInvalidated"; }, Qt::DirectConnection);
        qInfo() << "[multiview] connected beforeRendering/afterFrameEnd/shutdown hooks";
    }

    QVector<MultiviewTileDraw> draws;
    {
        QMutexLocker lock(&m_drawMutex);
        draws = m_draws;
    }
    node->setDraws(draws);
    // Tier (b): every tile samples its own cell of the sheet. Off (T0) the whole texture is one
    // picture in every tile, which needs no cell arithmetic.
    const bool cells = m_tileSheet && m_tileColumns > 0 && m_tileRows > 0;
    node->setCellGrid(cells ? m_tileColumns : 0, cells ? m_tileRows : 0);

    const qreal scaleX =
        (m_sheetWidth > 0 && width() > 0.0) ? width() / qreal(m_sheetWidth) : 1.0;
    const qreal scaleY =
        (m_sheetHeight > 0 && height() > 0.0) ? height() / qreal(m_sheetHeight) : 1.0;

    if (!w || width() < 1.0 || height() < 1.0 || draws.isEmpty()
        || !m_active.load(std::memory_order_relaxed)) {
        m_gateMs = 0;
        node->syncChildren(scaleX, scaleY, false);
        return node;
    }

    EngineBridge *bridge = m_bridge;
    QRhi *rhi = w->rhi();
    if (bridge == nullptr || !bridge->previewSharedResolved() || rhi == nullptr
        || rhi->backend() != QRhi::D3D11) {
        node->syncChildren(scaleX, scaleY, node->hasPicture());
        return node;
    }

    QString error;
    if (!node->ensureDevice(w, &error)) {
        static bool warnedDevice = false;
        if (!warnedDevice) {
            warnedDevice = true;
            qWarning().noquote() << "[multiview] grid consumer unavailable:" << error;
        }
        node->syncChildren(scaleX, scaleY, node->hasPicture());
        return node;
    }

    // The producing adapter is known from an earlier lease and is not ours: the shared texture and
    // fence cannot be opened here, and every acquire would take a lease this device cannot sign
    // free (the producer then waits on that slot forever). Keep the schematic and say why.
    if (m_luidMismatch.load(std::memory_order_relaxed)) {
        node->syncChildren(scaleX, scaleY, node->hasPicture());
        return node;
    }

    // One lease per painted frame, and never a second while one is open. The gate is also the
    // ring's publish rate: a present caused by another dock's animation must not take a lease the
    // ring will not have published a new frame for.
    const qint64 now = steadyNowMs();
    const int cadence = previewRingCadenceFps(m_measuredFps, programRingFps());
    const qint64 interval = previewRingGapMs(cadence);
    if (!node->leaseHeld() && (m_gateMs == 0 || now - m_gateMs >= interval)) {
        FerrousSharedPreview preview{};
        const qint32 code = acquireFrame(&preview);
        if (code != FERROUS_OK) {
            noteAcquireFailure(code);
            // A sheet that is merely early (E_AGAIN) is not a failure of T0: the last picture
            // stays on screen, and the chip says which source it is.
            node->syncChildren(scaleX, scaleY, node->hasPicture());
            return node;
        }
        m_gateMs = now;

        // From here the lease is this dock's: every exit closes it out on the acquired fence.
        if (preview.generation == 0 || preview.texture_handle == nullptr
            || preview.fence_handle == nullptr) {
            node->abandonLease(preview);
            m_acquireCode.store(FERROUS_E_ENGINE, std::memory_order_relaxed);
            node->syncChildren(scaleX, scaleY, node->hasPicture());
            return node;
        }
        if (!node->luidMatches(preview.adapter_luid)) {
            noteLuidMismatch(preview.adapter_luid, node->qtLuid());
            node->abandonLease(preview);
            node->syncChildren(scaleX, scaleY, false);
            return node;
        }

        MultiviewTextureNode::RingTexture *slot =
            node->ensureTexture(preview, w, rhi, &error);
        if (slot == nullptr) {
            qWarning().noquote() << "[multiview] slot import failed:" << error;
            noteAcquireFailure(FERROUS_E_ENGINE);
            node->abandonLease(preview);
            node->syncChildren(scaleX, scaleY, node->hasPicture());
            return node;
        }

        node->beginFrame(preview, slot);
        noteFrame(preview);
        m_framePainted = true;
        node->syncChildren(scaleX, scaleY, true);
        return node;
    }

    // No acquire this frame (rate gate, or a lease is still open): the last picture stays, exactly
    // as the pane keeps its last ring frame through a skipped publish.
    m_framePainted = node->hasPicture();
    node->syncChildren(scaleX, scaleY, node->hasPicture());
    return node;
}

void MultiviewTextureItem::onNodeDestroyed(MultiviewTextureNode *node)
{
    if (m_node == node)
        m_node = nullptr;
    // The lease gate is deliberately NOT touched here: ~MultiviewTextureNode calls this before it
    // releases the CPU lease, and that release has to be the one that claims the gate.
}

void MultiviewTextureItem::releaseResources()
{
    qInfo() << "[multiview] releaseResources";
    if (m_node) {
        m_node->destroyNow();
        delete m_node;
        m_node = nullptr;
    }
}
