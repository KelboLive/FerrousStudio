#pragma once

#include <QPointer>
#include <QQuickItem>
#include <QTimer>

#include <QtQml/qqmlregistration.h>

#include <atomic>

class VideoProducer;
class EnginePreviewSource;
class TextureNode;

// QQuickItem that draws a D3D11 shared texture produced outside Qt as a normal
// scene-graph node. Because it is ordinary QSG content, QML popups, overlays
// and other items can render above it.
//
// Ported from qt-texture-spike/textureitem.*.
class TextureItem : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QObject *producer READ producer WRITE setProducer NOTIFY producerChanged)
    Q_PROPERTY(QObject *engineProducer READ engineProducer WRITE setEngineProducer
                   NOTIFY engineProducerChanged)
    Q_PROPERTY(QString mappingText READ mappingText NOTIFY mappingTextChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)

public:
    explicit TextureItem(QQuickItem *parent = nullptr);
    ~TextureItem() override;

    QObject *producer() const;
    void setProducer(QObject *producer);

    QObject *engineProducer() const;
    void setEngineProducer(QObject *engineProducer);

    QString mappingText() const { return m_mappingText; }
    bool hasFrame() const { return m_hasFrame; }

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~TextureNode on the render thread.
    void onNodeDestroyed(TextureNode *node);

signals:
    void producerChanged();
    void engineProducerChanged();
    void mappingTextChanged();
    void hasFrameChanged();

protected:
    void geometryChange(const QRectF &newGeometry, const QRectF &oldGeometry) override;

private slots:
    void onTick();
    void updateMappingText();

private:
    void ensureRequestedSize(bool force);
    void setHasFrame(bool hasFrame);

    QPointer<QObject> m_producerObject;
    VideoProducer *m_producer = nullptr;
    EnginePreviewSource *m_engineSource = nullptr;

    QTimer m_tick;
    quint64 m_lastSerial = 0;
    QSize m_lastRequested;
    QString m_mappingText;
    bool m_hasFrame = false;
    std::atomic<bool> m_connectedRenderSignals{false};

    // Render-thread-only state.
    TextureNode *m_node = nullptr;
};
