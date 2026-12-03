#include "sharedpreviewcontroller.h"
#include "enginebridge.h"
#include "enginepreviewsource.h"
#include "videoproducer.h"

#include <QDebug>

SharedPreviewController::SharedPreviewController(EngineBridge *bridge, QObject *parent)
    : QObject(parent)
{
    m_started.start();

    // The local gradient starts immediately: it is both the first-paint path
    // and the warm fallback while the engine starts or its shared ring is
    // unsupported. TextureItem resizes it to the real item size in physical
    // pixels.
    m_local = new VideoProducer(this);
    m_local->start(960, 540, VideoProducer::Format::Bgra8);

    // The engine consumer only probes once the FFI reports a ready engine. It
    // owns no D3D objects itself; TextureItem does the import on Qt's device.
    m_engine = new EnginePreviewSource(bridge, this);

    m_statsTimer.setInterval(250);
    connect(&m_statsTimer, &QTimer::timeout, this, &SharedPreviewController::onStatsTick);
    m_statsTimer.start();
}

QString SharedPreviewController::formatName() const
{
    if (m_enginePath)
        return QStringLiteral("BGRA8");
    return m_local ? m_local->formatName() : QStringLiteral("unknown");
}

QObject *SharedPreviewController::producer() const
{
    if (m_enginePath && m_engine)
        return m_engine;
    return m_local;
}

QObject *SharedPreviewController::localProducer() const
{
    return m_local;
}

QObject *SharedPreviewController::engineProducer() const
{
    return m_engine;
}

quint64 SharedPreviewController::generation() const
{
    if (m_enginePath && m_engine)
        return m_engine->generation();
    return m_local ? m_local->frameSerial() : 0;
}

int SharedPreviewController::width() const
{
    if (m_enginePath && m_engine)
        return m_engine->width();
    return m_local ? m_local->width() : 0;
}

int SharedPreviewController::height() const
{
    if (m_enginePath && m_engine)
        return m_engine->height();
    return m_local ? m_local->height() : 0;
}

QString SharedPreviewController::pathText() const
{    if (!m_enabled)
        return QStringLiteral("preview disabled");
    if (m_enginePath)
        return QStringLiteral("engine shared texture");
    if (m_engine) {
        if (m_engine->luidMismatch())
            return QStringLiteral("local gradient (engine LUID mismatch)");
        if (m_engine->deviceFailed())
            return QStringLiteral("local gradient (engine device error)");
        if (m_engine->unsupported())
            return QStringLiteral("local gradient (engine shared unavailable)");
        return QStringLiteral("local gradient (engine shared starting)");
    }
    return QStringLiteral("local gradient");
}

void SharedPreviewController::setEnabled(bool enabled)
{
    if (m_enabled == enabled)
        return;
    m_enabled = enabled;

    if (m_engine)
        m_engine->setEnabled(enabled);

    if (!m_local) {
        emit enabledChanged();
        return;
    }

    if (enabled) {
        if (!m_local->isRunning()) {
            const int w = m_local->width() > 0 ? m_local->width() : 960;
            const int h = m_local->height() > 0 ? m_local->height() : 540;
            m_local->start(w, h, m_local->format());
        } else {
            m_local->setPaused(false);
        }
        m_statusText = QStringLiteral("shared texture starting");
    } else {
        m_local->setPaused(true);
        m_active = false;
        m_enginePath = false;
        m_statusText = QStringLiteral("shared texture paused");
    }

    qInfo().noquote() << "[shared-preview]"
                      << (enabled ? "enabled (engine shared + local fallback)"
                                  : "disabled");
    emit enabledChanged();
    emit producerChanged();
    emit statsChanged();
}

void SharedPreviewController::setFormat(const QString &name)
{
    if (!m_local)
        return;

    const QString key = name.trimmed().toLower();
    if (key == QStringLiteral("rgba16f"))
        m_local->setFormat(VideoProducer::Format::Rgba16f);
    else if (key == QStringLiteral("rgba8"))
        m_local->setFormat(VideoProducer::Format::Rgba8);
    else
        m_local->setFormat(VideoProducer::Format::Bgra8);

    qInfo().noquote() << "[shared-preview] local producer format ->"
                      << m_local->formatName()
                      << (m_enginePath ? "(engine shared path stays BGRA8)"
                                       : QString());
    emit statsChanged();
}

void SharedPreviewController::onStatsTick()
{
    if (!m_local)
        return;

    const bool engineActive = m_enabled && m_engine && m_engine->active();
    const bool pathChanged = engineActive != m_enginePath;
    m_enginePath = engineActive;

    if (m_enginePath) {
        m_fps = m_engine->fps();
        m_producerInfo = m_engine->detail();
        m_active = true;
        m_statusText = m_engine->statusText();
    } else {
        m_fps = m_local->fps();
        m_producerInfo = m_local->info();
        m_active = m_enabled && m_local->frames() > 0;

        if (!m_enabled) {
            m_statusText = QStringLiteral("shared texture paused");
        } else if (m_active) {
            m_statusText = QStringLiteral("local gradient · %1 fps")
                               .arg(m_fps, 0, 'f', 0);
        } else if (m_local->isRunning()) {
            m_statusText = QStringLiteral("local gradient waiting for first frame");
        } else {
            m_statusText = QStringLiteral("local gradient producer stopped");
        }

        if (m_enabled && m_engine) {
            if (m_engine->unsupported())
                m_statusText += QStringLiteral(" · engine shared unavailable");
            else if (m_engine->luidMismatch())
                m_statusText += QStringLiteral(" · engine LUID mismatch");
            else if (m_engine->serial() == 0)
                m_statusText += QStringLiteral(" · engine shared starting");
            else
                m_statusText += QStringLiteral(" · engine shared stalled");
        }
    }

    if (pathChanged) {
        qInfo().noquote() << "[shared-preview] active path ->" << pathText()
                          << "| engine:" << (m_engine ? m_engine->statusText()
                                                      : QStringLiteral("none"))
                          << "| local frames:" << m_local->frames();
        emit producerChanged();
    }

    // Last-resort fallback: neither the engine ring nor the local D3D11
    // producer has produced a frame. The child-HWND path still works.
    if (!m_nativeRequested && m_enabled && m_started.elapsed() > 6000
        && !m_enginePath && m_local->frames() == 0
        && (!m_engine || !m_engine->supported())) {
        m_nativeRequested = true;
        qWarning().noquote()
            << "[shared-preview] no GPU texture frames; requesting child-HWND fallback";
        emit nativeFallbackRequested();
    }

    qInfo().noquote()
        << QStringLiteral("[shared-preview-stats] path=%1 fps=%2 frames=%3 size=%4x%5 "
                          "format=%6 gen=%7 active=%8")
               .arg(pathText())
               .arg(m_fps, 0, 'f', 2)
               .arg(m_enginePath ? m_engine->serial() : m_local->frames())
               .arg(m_enginePath ? m_engine->width() : m_local->width())
               .arg(m_enginePath ? m_engine->height() : m_local->height())
               .arg(formatName())
               .arg(m_enginePath ? m_engine->generation() : m_local->frameSerial())
               .arg(m_active ? 1 : 0);
    emit statsChanged();
}
