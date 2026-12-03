#include "sharedpreviewcontroller.h"
#include "videoproducer.h"

#include <QDebug>

SharedPreviewController::SharedPreviewController(QObject *parent)
    : QObject(parent)
{
    m_producer = new VideoProducer(this);

    // Start before QML exists so the first TextureItem import has a valid
    // shared handle. TextureItem immediately resizes it to the real item size
    // in physical pixels.
    m_producer->start(960, 540, VideoProducer::Format::Bgra8);

    m_statsTimer.setInterval(1000);
    connect(&m_statsTimer, &QTimer::timeout, this, &SharedPreviewController::onStatsTick);
    m_statsTimer.start();
}

QString SharedPreviewController::formatName() const
{
    return m_producer ? m_producer->formatName() : QStringLiteral("unknown");
}

QObject *SharedPreviewController::producer() const
{
    return m_producer;
}

void SharedPreviewController::setEnabled(bool enabled)
{
    if (m_enabled == enabled) {
        return;
    }
    m_enabled = enabled;

    if (!m_producer) {
        emit enabledChanged();
        return;
    }

    if (enabled) {
        if (!m_producer->isRunning()) {
            const int w = m_producer->width() > 0 ? m_producer->width() : 960;
            const int h = m_producer->height() > 0 ? m_producer->height() : 540;
            m_producer->start(w, h, m_producer->format());
        } else {
            m_producer->setPaused(false);
        }
        m_statusText = QStringLiteral("shared texture starting");
    } else {
        m_producer->setPaused(true);
        m_active = false;
        m_statusText = QStringLiteral("shared texture paused");
    }

    qInfo().noquote() << "[shared-preview]"
                      << (enabled ? "enabled (QSG texture path)" : "disabled");
    emit enabledChanged();
    emit statsChanged();
}

void SharedPreviewController::setFormat(const QString &name)
{
    if (!m_producer) {
        return;
    }

    const QString key = name.trimmed().toLower();
    if (key == QStringLiteral("rgba16f")) {
        m_producer->setFormat(VideoProducer::Format::Rgba16f);
    } else if (key == QStringLiteral("rgba8")) {
        m_producer->setFormat(VideoProducer::Format::Rgba8);
    } else {
        m_producer->setFormat(VideoProducer::Format::Bgra8);
    }

    qInfo().noquote() << "[shared-preview] producer format ->"
                      << m_producer->formatName();
    emit statsChanged();
}

void SharedPreviewController::onStatsTick()
{
    if (!m_producer) {
        return;
    }

    m_fps = m_producer->fps();
    m_producerInfo = m_producer->info();
    m_active = m_enabled && m_producer->frames() > 0;

    if (!m_enabled) {
        m_statusText = QStringLiteral("shared texture paused");
    } else if (m_active) {
        m_statusText = QStringLiteral("shared texture live · %1 · %2 fps")
                           .arg(m_producer->formatName())
                           .arg(m_fps, 0, 'f', 0);
    } else if (m_producer->isRunning()) {
        m_statusText = QStringLiteral("shared texture waiting for first frame");
    } else {
        m_statusText = QStringLiteral("shared texture producer stopped");
    }

    qInfo().noquote()
        << QStringLiteral("[shared-preview-stats] fps=%1 frames=%2 size=%3x%4 "
                          "format=%5 gen=%6 active=%7")
               .arg(m_fps, 0, 'f', 2)
               .arg(m_producer->frames())
               .arg(m_producer->width())
               .arg(m_producer->height())
               .arg(m_producer->formatName())
               .arg(m_producer->frameSerial())
               .arg(m_active ? 1 : 0);
    emit statsChanged();
}
