#include "spikecontroller.h"
#include "videoproducer.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QImage>
#include <QQuickWindow>

#include <dwmapi.h>
#include <windows.h>

namespace {

VideoProducer::Format parseFormat(const QString &name)
{
    const QString lower = name.trimmed().toLower();
    if (lower == QLatin1String("rgba16f") || lower == QLatin1String("rgba16"))
        return VideoProducer::Format::Rgba16f;
    if (lower == QLatin1String("rgba8"))
        return VideoProducer::Format::Rgba8;
    return VideoProducer::Format::Bgra8;
}

} // namespace

SpikeController::SpikeController(QObject *parent)
    : QObject(parent)
{
    m_producer = new VideoProducer(this);

    m_statsTimer.setInterval(1000);
    connect(&m_statsTimer, &QTimer::timeout, this, &SpikeController::onStatsTick);

    m_heartbeat.setInterval(16);
    m_heartbeat.setTimerType(Qt::PreciseTimer);
    connect(&m_heartbeat, &QTimer::timeout, this, [this] {
        const qint64 now = m_clock.nsecsElapsed();
        if (m_lastHeartbeatNs > 0) {
            const double gapMs = double(now - m_lastHeartbeatNs) / 1.0e6;
            if (gapMs > m_uiMaxGapMs && gapMs < 2000.0) {
                m_uiMaxGapMs = gapMs;
            }
        }
        m_lastHeartbeatNs = now;
    });
}

SpikeController::~SpikeController()
{
    shutdown();
}

QObject *SpikeController::producerObject() const
{
    return m_producer;
}

QString SpikeController::producerInfo() const
{
    return m_producer ? m_producer->info() : QString();
}

QString SpikeController::formatName() const
{
    return m_producer ? m_producer->formatName() : QStringLiteral("BGRA8");
}

void SpikeController::setOutputDir(const QString &directory)
{
    m_outputDir = QDir(directory).absolutePath();
    QDir().mkpath(m_outputDir);
}

void SpikeController::setInitialFormat(const QString &name)
{
    m_initialFormat = name;
}

void SpikeController::attach(QObject *windowObject)
{
    if (m_window) {
        return;
    }

    auto *window = qobject_cast<QQuickWindow *>(windowObject);
    if (!window) {
        qWarning() << "[spike] attach() needs a QQuickWindow (ApplicationWindow)";
        return;
    }

    m_window = window;
    m_clock.start();
    m_lastHeartbeatNs = m_clock.nsecsElapsed();
    m_lastStatsMs = 0;

    connect(window, &QQuickWindow::frameSwapped, this,
            [this] { m_qtFrameCount.fetch_add(1, std::memory_order_relaxed); },
            Qt::DirectConnection);
    connect(window, &QWindow::visibilityChanged, this,
            [this](QWindow::Visibility visibility) {
                if (m_producer) {
                    const bool visible = visibility != QWindow::Hidden &&
                                         visibility != QWindow::Minimized;
                    m_producer->setPaused(!visible);
                }
            });
    connect(qApp, &QCoreApplication::aboutToQuit, this,
            &SpikeController::shutdown);

    m_statsTimer.start();
    m_heartbeat.start();

    m_producer->start(1280, 720, parseFormat(m_initialFormat));

    qInfo().noquote() << "[spike] attached to" << window->title()
                      << "| RHI backend" << int(window->graphicsApi())
                      << "| output" << m_outputDir;

    if (m_demo) {
        QTimer::singleShot(600, this, &SpikeController::startDemo);
    }
}

void SpikeController::setFormat(const QString &name)
{
    if (!m_producer) {
        return;
    }
    const VideoProducer::Format format = parseFormat(name);
    qInfo().noquote() << "[spike] switching producer format to"
                      << VideoProducer::formatName(format);
    m_producer->setFormat(format);
    emit statsChanged();
}

void SpikeController::capture(const QString &name)
{
    if (!m_captureEnabled) {
        qInfo().noquote() << "[capture] skipped (captures disabled):" << name;
        return;
    }
    if (!m_window) {
        qWarning() << "[capture] no window";
        return;
    }

    QString directory = m_outputDir;
    if (directory.isEmpty()) {
        directory = QDir::current().filePath(QStringLiteral("shots"));
    }
    if (!QDir().mkpath(directory)) {
        qWarning() << "[capture] cannot create" << directory;
        return;
    }

    if (!m_screenOnlyCaptures) {
        const QImage grab = m_window->grabWindow();
        if (!grab.isNull()) {
            const QString path =
                QDir(directory).filePath(name + QStringLiteral("_grab.png"));
            if (grab.save(path)) {
                qInfo().noquote() << "[capture] Qt Quick grab ->" << path
                                  << grab.size() << "DPR" << grab.devicePixelRatio();
            }
        } else {
            qWarning() << "[capture] grabWindow returned null";
        }
    }

    captureState(name);

    const QString screenPath =
        QDir(directory).filePath(name + QStringLiteral("_screen.png"));
    if (captureDesktop(screenPath)) {
        qInfo().noquote() << "[capture] desktop BitBlt ->" << screenPath;
    }
}

void SpikeController::captureState(const QString &name)
{
    if (!m_window || !m_producer) {
        return;
    }
    qInfo().noquote() << "[capture] state" << name
                      << "| format" << m_producer->formatName()
                      << "| texture" << m_producer->width() << "x"
                      << m_producer->height()
                      << "| item" << m_window->width() << "x" << m_window->height()
                      << "| DPR" << m_window->effectiveDevicePixelRatio()
                      << "| producerFPS" << m_producer->fps();
}

bool SpikeController::captureDesktop(const QString &path)
{
    if (!m_window) {
        return false;
    }

    const HWND hwnd = reinterpret_cast<HWND>(m_window->winId());
    RECT rect{};
    if (!GetWindowRect(hwnd, &rect)) {
        return false;
    }
    const int width = rect.right - rect.left;
    const int height = rect.bottom - rect.top;
    if (width <= 0 || height <= 0) {
        return false;
    }

    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = width;
    info.bmiHeader.biHeight = -height; // top-down
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;

    HDC screenDc = GetDC(nullptr);
    HDC memoryDc = CreateCompatibleDC(screenDc);
    void *bits = nullptr;
    HBITMAP dib = CreateDIBSection(screenDc, &info, DIB_RGB_COLORS, &bits, nullptr, 0);
    bool saved = false;

    if (memoryDc && dib && bits) {
        HGDIOBJ old = SelectObject(memoryDc, dib);
        const BOOL ok = BitBlt(memoryDc, 0, 0, width, height, screenDc, rect.left,
                               rect.top, SRCCOPY);
        GdiFlush();
        if (ok) {
            const QImage image(static_cast<const uchar *>(bits), width, height,
                               width * 4, QImage::Format_RGB32);
            saved = image.copy().save(path);
        }
        SelectObject(memoryDc, old);
    }

    if (dib) {
        DeleteObject(dib);
    }
    if (memoryDc) {
        DeleteDC(memoryDc);
    }
    if (screenDc) {
        ReleaseDC(nullptr, screenDc);
    }
    return saved;
}

void SpikeController::onStatsTick()
{
    if (!m_producer) {
        return;
    }

    const qint64 nowMs = m_clock.elapsed();
    const qint64 deltaMs = nowMs - m_lastStatsMs;
    m_lastStatsMs = nowMs;

    const quint64 frames = m_qtFrameCount.load(std::memory_order_relaxed);
    if (deltaMs > 0) {
        m_qtFps = double(frames - m_lastQtFrames) * 1000.0 / double(deltaMs);
    }
    m_lastQtFrames = frames;

    m_statsText =
        QStringLiteral("%1 | producer %2 fps / %3 ms CPU | Qt %4 fps | "
                       "UI gap max %5 ms | texture %6x%7 gen %8")
            .arg(m_producer->formatName())
            .arg(m_producer->fps(), 0, 'f', 1)
            .arg(m_producer->cpuMs(), 0, 'f', 2)
            .arg(m_qtFps, 0, 'f', 1)
            .arg(m_uiMaxGapMs, 0, 'f', 1)
            .arg(m_producer->width())
            .arg(m_producer->height())
            .arg(m_producer->frameSerial());

    qInfo().noquote() << "[stats] producerFPS="
                      << QString::number(m_producer->fps(), 'f', 2)
                      << "qtFPS=" << QString::number(m_qtFps, 'f', 2)
                      << "producerCPUms="
                      << QString::number(m_producer->cpuMs(), 'f', 2)
                      << "uiMaxGap=" << QString::number(m_uiMaxGapMs, 'f', 1)
                      << "frames=" << m_producer->frames()
                      << "serial=" << m_producer->frameSerial()
                      << "texture=" << m_producer->width() << "x"
                      << m_producer->height()
                      << "format=" << m_producer->formatName();

    emit statsChanged();
}

void SpikeController::startDemo()
{
    if (!m_window) {
        return;
    }

    qInfo() << "[demo] starting scripted evidence run";
    m_window->setFlag(Qt::WindowStaysOnTopHint, true);
    m_window->setPosition(40, 40);
    m_window->resize(1280, 820);
    m_window->show();

    QTimer::singleShot(2200, this, [this] {
        capture(QStringLiteral("01_texture_bgra8"));
        emit demoOpenPopup();
    });
    QTimer::singleShot(3800, this, [this] {
        capture(QStringLiteral("02_popup_over_texture"));
    });
    QTimer::singleShot(4600, this, [this] {
        emit demoClosePopup();
        emit demoOpenCombo();
    });
    QTimer::singleShot(5400, this, [this] {
        capture(QStringLiteral("03_combobox_over_texture"));
        emit demoCloseCombo();
    });
    QTimer::singleShot(6400, this, [this] {
        m_window->resize(1400, 900);
        emit demoNarrow();
    });
    QTimer::singleShot(7800, this, [this] {
        capture(QStringLiteral("04_resized_1400x900"));
    });
    QTimer::singleShot(8600, this, [this] {
        setFormat(QStringLiteral("rgba16f"));
    });
    QTimer::singleShot(10100, this, [this] {
        capture(QStringLiteral("05_rgba16f"));
    });
    QTimer::singleShot(10600, this, [this] {
        emit demoShowFloating();
    });
    QTimer::singleShot(11600, this, [this] {
        capture(QStringLiteral("06_floating_window"));
    });
    QTimer::singleShot(12200, this, [this] {
        emit demoHideFloating();
        setFormat(QStringLiteral("rgba8"));
    });
    QTimer::singleShot(13400, this, [this] {
        capture(QStringLiteral("07_rgba8_from_native"));
    });
    QTimer::singleShot(14000, this, [this] {
        setFormat(QStringLiteral("bgra8"));
        emit demoWide();
        m_window->resize(1280, 820);
    });
    QTimer::singleShot(15200, this, [this] {
        capture(QStringLiteral("08_restored_bgra8"));
    });
    QTimer::singleShot(16200, this, [] { QCoreApplication::quit(); });
}

void SpikeController::quit()
{
    QCoreApplication::quit();
}

void SpikeController::shutdown()
{
    if (m_shuttingDown) {
        return;
    }
    m_shuttingDown = true;

    m_statsTimer.stop();
    m_heartbeat.stop();
    if (m_producer) {
        m_producer->stop();
    }
    if (m_window) {
        // Give Qt a chance to destroy the scene graph (and therefore the
        // imported QSGTexture) while the RHI device is still alive.
        qInfo() << "[spike] requesting early scene-graph release";
        m_window->releaseResources();
    }
    qInfo() << "[spike] shutdown complete (producer stopped, imports released by QSG)";
}
