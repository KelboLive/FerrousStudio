#include "textureitem.h"
#include "videoproducer.h"

#include <QDebug>
#include <QQuickWindow>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QtQuick/qsgtexture_platform.h>
#include <rhi/qrhi.h>
#include <rhi/qrhi_platform.h>

#include <d3d11.h>
#include <d3d11_1.h>
#include <dxgi1_2.h>
#include <wrl/client.h>

#include <atomic>
#include <cmath>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

QSGTexture *makeRhiTexture(QRhiTexture::Format format, ID3D11Texture2D *native,
                           const QSize &size, QQuickWindow *window, QRhi *rhi)
{
    QRhiTexture *rhiTexture = rhi->newTexture(format, size, 1, {});
    if (!rhiTexture) {
        return nullptr;
    }

    // Native ownership is not taken by QRhiTexture::createFrom(). The caller
    // keeps the opened ID3D11Texture2D alive in TextureNode::m_native.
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

} // namespace

// ---------------------------------------------------------------------------
// QSG node: owns the QSGTexture wrapper and the opened native resources.
// ---------------------------------------------------------------------------
class TextureNode : public QSGSimpleTextureNode
{
public:
    explicit TextureNode(TextureItem *owner, QQuickWindow *window)
        : m_owner(owner)
        , m_window(window)
    {
    }

    QQuickWindow *window() const { return m_window; }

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
        // process exit) instead of calling into a destroyed QRhi.
        clear(false);
        qInfo() << "[texture] ~TextureNode done";
    }

    void destroyNow()
    {
        qInfo() << "[texture] TextureNode::destroyNow";
        clear(true);
    }

    quint64 generation() const { return m_generation; }
    QString path() const { return m_path; }

    bool adopt(ComPtr<ID3D11Texture2D> native,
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
        setTexture(next);
        delete old;

        // Keep the previous native texture and its keyed mutex alive. Qt does
        // not own them, and the GPU may still be sampling the old texture.
        if (m_native) {
            m_retired.push_back({m_native, m_mutex});
        }
        m_native = native;
        m_mutex = mutex;
        m_generation = frame.generation;
        m_path = path;
        m_acquired = false;
        return true;
    }

    void acquireForRender()
    {
        if (!m_mutex) {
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
        // possible tearing is preferable to a one-second stall; production
        // should use N-buffered textures / a shared fence instead.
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
        if (m_mutex && m_acquired) {
            m_mutex->ReleaseSync(0);
            m_acquired = false;
        }
    }

private:
    void clear(bool deleteTexture)
    {
        if (m_qsg) {
            // Do NOT call setTexture(nullptr): QSGSimpleTextureNode::setTexture
            // asserts a non-null texture and dereferences it.
            qInfo().noquote() << "[texture] node clear: detach QSGTexture"
                              << (deleteTexture ? "(delete)" : "(leak at exit)");
            if (deleteTexture) {
                delete m_qsg;
                qInfo() << "[texture] clear: delete QSGTexture done";
            }
            m_qsg = nullptr;
        }
        m_mutex.Reset();
        m_native.Reset();
        m_retired.clear();
        m_acquired = false;
    }

    struct Retired
    {
        ComPtr<ID3D11Texture2D> native;
        ComPtr<IDXGIKeyedMutex> mutex;
    };

    QPointer<TextureItem> m_owner;
    QQuickWindow *m_window = nullptr;
    QSGTexture *m_qsg = nullptr;
    ComPtr<ID3D11Texture2D> m_native;
    ComPtr<IDXGIKeyedMutex> m_mutex;
    std::vector<Retired> m_retired;
    quint64 m_generation = 0;
    QString m_path;
    bool m_acquired = false;
    std::atomic<int> m_acquireTimeouts{0};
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
        m_tick.start();
        ensureRequestedSize(true);
        update();
    } else {
        m_tick.stop();
        setHasFrame(false);
    }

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
    if (!m_producer) {
        return;
    }

    QQuickWindow *w = window();
    const bool visible = w && w->isVisible() && isVisible() &&
                         w->visibility() != QWindow::Minimized &&
                         w->visibility() != QWindow::Hidden;
    m_producer->setPaused(!visible);
    if (!visible) {
        return;
    }

    ensureRequestedSize(false);

    const quint64 serial = m_producer->frameSerial();
    if (serial != m_lastSerial) {
        m_lastSerial = serial;
        update();
    }

    // Qt Quick's render loop can drop into a low-power cadence when the scene
    // has no QML animations. A live preview must keep producing frames, so
    // drive the window explicitly at the producer cadence.
    w->update();

    updateMappingText();
}

void TextureItem::updateMappingText()
{
    QString text;
    if (m_producer) {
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
    }
    m_node = node;

    if (w && !m_connectedRenderSignals.exchange(true)) {
        // Direct connections: these run on the scene-graph render thread.
        // The keyed mutex must be held for the whole Qt render submission so
        // the producer cannot overwrite the texture while Qt samples it.
        // The window capture prevents a stale connection from an old floating
        // window from touching the new window's node.
        connect(w, &QQuickWindow::beforeRendering, this,
                [this, w] {
                    if (m_node && m_node->window() == w) {
                        m_node->acquireForRender();
                    }
                },
                Qt::DirectConnection);
        // afterFrameEnd is emitted after the frame has been submitted to the
        // graphics queue. Releasing on afterRendering would be too early: the
        // scene graph has only recorded its commands at that point, so the
        // producer could overwrite the texture before the GPU sampled it.
        connect(w, &QQuickWindow::afterFrameEnd, this,
                [this, w] {
                    if (m_node && m_node->window() == w) {
                        m_node->releaseAfterFrame();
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

    if (!m_producer || !w || width() < 1.0 || height() < 1.0) {
        return node;
    }

    const quint64 serial = m_producer->frameSerial();
    if (serial == node->generation()) {
        return node;
    }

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
    if (!node->adopt(native, frame, w, rhi, &error)) {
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
