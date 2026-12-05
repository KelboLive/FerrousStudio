#include "previewcontroller.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QImage>
#include <QQuickItem>
#include <QQuickWindow>
#include <QScreen>

#include <cmath>

#include <dwmapi.h>
#include <windowsx.h>

namespace {

constexpr wchar_t kChildClassName[] = L"FerrousShellPreviewChild";

LRESULT CALLBACK previewChildProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam)
{
    (void)wParam;
    switch (message) {
    case WM_ERASEBKGND:
        return 1; // D3D owns the surface.
    case WM_LBUTTONDOWN:
        qInfo().noquote()
            << "[preview] WM_LBUTTONDOWN at" << GET_X_LPARAM(lParam) << GET_Y_LPARAM(lParam)
            << "- the click stays in the native child (airspace)";
        return 0;
    default:
        break;
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
}

QImage captureWithPrintWindow(HWND hwnd, const QRect &rect)
{
    if (!hwnd || rect.width() <= 0 || rect.height() <= 0)
        return {};

    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = rect.width();
    info.bmiHeader.biHeight = -rect.height(); // top-down
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;

    HDC screenDc = GetDC(nullptr);
    HDC memoryDc = CreateCompatibleDC(screenDc);
    void *bits = nullptr;
    HBITMAP dib = CreateDIBSection(screenDc, &info, DIB_RGB_COLORS, &bits, nullptr, 0);
    QImage image;
    if (memoryDc && dib && bits) {
        HGDIOBJ old = SelectObject(memoryDc, dib);
        const BOOL ok = PrintWindow(hwnd, memoryDc, 2 /* PW_RENDERFULLCONTENT */);
        GdiFlush();
        if (ok) {
            image = QImage(static_cast<const uchar *>(bits), rect.width(), rect.height(),
                           rect.width() * 4, QImage::Format_RGB32)
                        .copy();
        }
        SelectObject(memoryDc, old);
    }
    if (dib)
        DeleteObject(dib);
    if (memoryDc)
        DeleteDC(memoryDc);
    if (screenDc)
        ReleaseDC(nullptr, screenDc);
    return image;
}

} // namespace

PreviewController::PreviewController(QObject *parent)
    : QObject(parent)
{
    m_trackTimer.setInterval(16);
    m_trackTimer.setTimerType(Qt::PreciseTimer);
    connect(&m_trackTimer, &QTimer::timeout, this, &PreviewController::onTrackTick);

    m_statsTimer.setInterval(1000);
    connect(&m_statsTimer, &QTimer::timeout, this, &PreviewController::onStatsTick);

    m_heartbeatClock.start();
}

PreviewController::~PreviewController()
{
    shutdown();
}

void PreviewController::setEnabled(bool enabled)
{
    if (m_enabled == enabled)
        return;
    m_enabled = enabled;
    if (!enabled) {
        m_renderer.setPaused(true);
        if (m_childHwnd && IsWindow(m_childHwnd) && m_childShown) {
            ShowWindow(m_childHwnd, SW_HIDE);
            m_childShown = false;
        }
        setActive(false);
        m_trackTimer.stop();
        m_statsTimer.stop();
        setStatusText(QStringLiteral("preview disabled"));
    } else {
        m_rendererFailed = false;
        setStatusText(QStringLiteral("preview resuming"));
        m_renderer.setPaused(false);
        if (m_childHwnd) {
            m_lastHeartbeatNs = m_heartbeatClock.nsecsElapsed();
            m_trackTimer.start();
            m_statsTimer.start();
        }
    }
    emit enabledChanged();
    updateGeometry();
}

void PreviewController::setCornerRadius(double radius)
{
    if (qFuzzyCompare(m_cornerRadius, radius))
        return;
    m_cornerRadius = radius;
    updateGeometry();
    emit statsChanged();
}

void PreviewController::attach(QObject *windowObject, QQuickItem *item)
{
    if (m_attached)
        return;

    auto *window = qobject_cast<QQuickWindow *>(windowObject);
    if (!window || !item) {
        setStatusText(QStringLiteral("preview attach failed (no window/item)"));
        qWarning() << "[preview] attach() needs a QQuickWindow and previewArea";
        return;
    }

    m_window = window;
    m_item = item;
    m_attached = true;

    connect(m_item, &QQuickItem::xChanged, this, &PreviewController::updateGeometry);
    connect(m_item, &QQuickItem::yChanged, this, &PreviewController::updateGeometry);
    connect(m_item, &QQuickItem::widthChanged, this, &PreviewController::updateGeometry);
    connect(m_item, &QQuickItem::heightChanged, this, &PreviewController::updateGeometry);
    connect(m_item, &QQuickItem::visibleChanged, this, &PreviewController::updateGeometry);
    connect(m_window, &QWindow::widthChanged, this, &PreviewController::updateGeometry);
    connect(m_window, &QWindow::heightChanged, this, &PreviewController::updateGeometry);
    connect(m_window, &QWindow::screenChanged, this,
            [this](QScreen *) { updateGeometry(); });
    connect(m_window, &QWindow::visibilityChanged, this,
            [this](QWindow::Visibility) { updateGeometry(); });
    connect(qApp, &QCoreApplication::aboutToQuit, this, &PreviewController::shutdown);
    m_window->installEventFilter(this);

    createChildWindow();
    if (!m_childHwnd) {
        setStatusText(QStringLiteral("preview child HWND failed"));
        return;
    }

    m_lastHeartbeatNs = m_heartbeatClock.nsecsElapsed();
    // Only run the 16 ms tracker and the 1 Hz logger when the child-HWND fallback is actually on.
    // They used to start unconditionally, so a disabled (default) fallback still tracked geometry
    // and logged `[preview-stats]` every second.
    if (m_enabled) {
        m_trackTimer.start();
        m_statsTimer.start();
    }
    updateGeometry();

    qInfo().noquote() << "[preview] attached to" << m_window->title()
                      << "parent HWND" << reinterpret_cast<quintptr>(m_parentHwnd);
}

void PreviewController::createChildWindow()
{
    if (!m_window)
        return;

    m_parentHwnd = reinterpret_cast<HWND>(m_window->winId());
    if (!IsWindow(m_parentHwnd)) {
        qWarning() << "[preview] top-level HWND is not valid yet";
        return;
    }

    if (!m_classRegistered) {
        WNDCLASSEXW wc{};
        wc.cbSize = sizeof(wc);
        wc.style = 0;
        wc.lpfnWndProc = previewChildProc;
        wc.hInstance = GetModuleHandleW(nullptr);
        wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
        wc.hbrBackground = nullptr;
        wc.lpszClassName = kChildClassName;
        if (!RegisterClassExW(&wc) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS) {
            qWarning() << "[preview] RegisterClassExW failed" << GetLastError();
            return;
        }
        m_classRegistered = true;
    }

    // Make sure the parent does not GDI-paint over the child area.
    const LONG_PTR style = GetWindowLongPtrW(m_parentHwnd, GWL_STYLE);
    if (!(style & WS_CLIPCHILDREN)) {
        SetWindowLongPtrW(m_parentHwnd, GWL_STYLE, style | WS_CLIPCHILDREN);
    }

    // Hidden on purpose: updateGeometry() shows it after the first Present.
    m_childHwnd = CreateWindowExW(
        0, kChildClassName, L"Ferrous native preview child",
        WS_CHILD | WS_CLIPSIBLINGS, 0, 0, 1, 1, m_parentHwnd, nullptr,
        GetModuleHandleW(nullptr), nullptr);
    if (!m_childHwnd) {
        qWarning() << "[preview] CreateWindowExW failed" << GetLastError();
        return;
    }

    qInfo().noquote() << "[preview] created hidden child HWND"
                      << reinterpret_cast<quintptr>(m_childHwnd) << "as WS_CHILD";
}

void PreviewController::destroyChildWindow()
{
    if (m_childHwnd) {
        if (IsWindow(m_childHwnd)) {
            ShowWindow(m_childHwnd, SW_HIDE);
            DestroyWindow(m_childHwnd);
        }
        qInfo() << "[preview] destroyed child HWND";
        m_childHwnd = nullptr;
    }
    m_childShown = false;
    m_presented = false;
}

void PreviewController::updateGeometry()
{
    if (m_shuttingDown || !m_window || !m_item || !m_childHwnd)
        return;
    if (!IsWindow(m_childHwnd) || !IsWindow(m_parentHwnd))
        return;

    if (!m_enabled) {
        if (m_childShown) {
            ShowWindow(m_childHwnd, SW_HIDE);
            m_childShown = false;
            setActive(false);
        }
        m_renderer.setPaused(true);
        setStatusText(QStringLiteral("preview disabled"));
        return;
    }

    // KDDW can reparent the guest preview into a floating QQuickWindow. The
    // child HWND is parented to the main window, so drawing it there would put
    // the native surface in the wrong place. Hide it instead; the shared
    // texture path is the only preview that follows a floating dock.
    if (m_item->window() != m_window) {
        if (m_childShown) {
            ShowWindow(m_childHwnd, SW_HIDE);
            m_childShown = false;
            setActive(false);
            qInfo() << "[preview] child hidden: preview dock moved to another window";
        }
        m_renderer.setPaused(true);
        setStatusText(QStringLiteral("preview floating (use shared texture)"));
        return;
    }

    const bool windowVisible = m_window->isVisible() &&
                               m_window->visibility() != QWindow::Minimized &&
                               m_window->visibility() != QWindow::Hidden;
    const bool itemVisible = m_item->isVisible() && m_item->width() > 0.5 &&
                             m_item->height() > 0.5;
    if (!windowVisible || !itemVisible) {
        if (m_childShown) {
            ShowWindow(m_childHwnd, SW_HIDE);
            m_childShown = false;
            setActive(false);
            qInfo() << "[preview] hidden (window/item not visible)";
        }
        m_renderer.setPaused(true);
        setStatusText(QStringLiteral("preview hidden"));
        return;
    }

    const QRectF sceneRect = m_item->mapRectToScene(
        QRectF(0.0, 0.0, m_item->width(), m_item->height()));
    const qreal dpr = m_window->effectiveDevicePixelRatio();
    const QRect pixelRect(static_cast<int>(std::lround(sceneRect.x() * dpr)),
                          static_cast<int>(std::lround(sceneRect.y() * dpr)),
                          static_cast<int>(std::lround(sceneRect.width() * dpr)),
                          static_cast<int>(std::lround(sceneRect.height() * dpr)));

    if (pixelRect.width() < 2 || pixelRect.height() < 2) {
        if (m_childShown) {
            ShowWindow(m_childHwnd, SW_HIDE);
            m_childShown = false;
            setActive(false);
        }
        m_renderer.setPaused(true);
        setStatusText(QStringLiteral("preview too small"));
        return;
    }

    const int radiusPx = qMax(2, qRound(m_cornerRadius * dpr));
    const bool geometryChanged = pixelRect != m_lastPixelRect;
    const bool radiusChanged = radiusPx != m_lastRadiusPx;

    if (geometryChanged || radiusChanged) {
        if (m_rendererStarted && geometryChanged)
            m_renderer.resize(pixelRect.width(), pixelRect.height());
        SetWindowPos(m_childHwnd, HWND_TOP, pixelRect.x(), pixelRect.y(),
                     pixelRect.width(), pixelRect.height(),
                     SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        if (radiusChanged || geometryChanged) {
            HRGN region = CreateRoundRectRgn(0, 0, pixelRect.width() + 1,
                                             pixelRect.height() + 1, radiusPx * 2,
                                             radiusPx * 2);
            if (region) {
                if (!SetWindowRgn(m_childHwnd, region, TRUE))
                    DeleteObject(region);
            }
        }
        m_lastPixelRect = pixelRect;
        m_lastRadiusPx = radiusPx;
    }

    if (!m_rendererStarted && !m_rendererFailed) {
        m_rendererStarted = m_renderer.start(m_childHwnd, pixelRect.width(),
                                             pixelRect.height());
        if (!m_rendererStarted) {
            m_rendererFailed = true;
            qWarning() << "[preview] renderer start failed";
            setStatusText(QStringLiteral("preview renderer failed"));
        } else {
            setStatusText(QStringLiteral("preview waiting for first present"));
        }
    }

    if (m_rendererStarted) {
        m_renderer.setPaused(false);
        if (!m_renderer.hasPresented()) {
            setStatusText(QStringLiteral("preview waiting for first present"));
        } else if (!m_childShown) {
            ShowWindow(m_childHwnd, SW_SHOWNOACTIVATE);
            m_childShown = true;
            m_presented = true;
            setActive(true);
            setStatusText(QStringLiteral("preview live"));
            qInfo().noquote() << "[preview] first present received, showing child at"
                              << pixelRect;
        } else {
            setStatusText(QStringLiteral("preview live"));
        }
    }

    const QString text =
        QStringLiteral("item %1x%2 logical @ (%3,%4) | DPR %5 | child %6x%7 px @ (%8,%9) | radius %10 px")
            .arg(m_item->width(), 0, 'f', 1)
            .arg(m_item->height(), 0, 'f', 1)
            .arg(sceneRect.x(), 0, 'f', 1)
            .arg(sceneRect.y(), 0, 'f', 1)
            .arg(dpr, 0, 'f', 3)
            .arg(pixelRect.width())
            .arg(pixelRect.height())
            .arg(pixelRect.x())
            .arg(pixelRect.y())
            .arg(radiusPx);
    setMappingText(text);
}

void PreviewController::setActive(bool active)
{
    Q_UNUSED(active)
    emit statsChanged();
}

void PreviewController::setMappingText(const QString &text)
{
    if (m_mappingText == text)
        return;
    m_mappingText = text;
    emit statsChanged();
}

void PreviewController::setStatusText(const QString &text)
{
    if (m_statusText == text)
        return;
    m_statusText = text;
    emit statsChanged();
}

void PreviewController::onTrackTick()
{
    const qint64 now = m_heartbeatClock.nsecsElapsed();
    if (m_lastHeartbeatNs > 0) {
        const double gapMs = static_cast<double>(now - m_lastHeartbeatNs) / 1.0e6;
        if (gapMs > m_uiMaxGapMs && gapMs < 2000.0)
            m_uiMaxGapMs = gapMs;
    }
    m_lastHeartbeatNs = now;
    updateGeometry();
}

void PreviewController::onStatsTick()
{
    m_fps = m_renderer.fps();
    m_rendererInfo = m_renderer.info();

    if (m_rendererStarted && !m_renderer.running() && m_childShown) {
        // The render thread stopped after a device failure; hide the stale
        // child rather than presenting a frozen surface.
        ShowWindow(m_childHwnd, SW_HIDE);
        m_childShown = false;
        setActive(false);
        setStatusText(QStringLiteral("preview renderer stopped"));
    }

    qInfo().noquote()
        << QStringLiteral("[preview-stats] childFPS=%1 frames=%2 uiMaxGap=%3ms dpr=%4")
               .arg(m_fps, 0, 'f', 2)
               .arg(m_renderer.frames())
               .arg(m_uiMaxGapMs, 0, 'f', 1)
               .arg(m_window ? m_window->effectiveDevicePixelRatio() : 0.0, 0, 'f', 3);
    emit statsChanged();
}

bool PreviewController::capture(const QString &name)
{
    if (!m_window || !IsWindow(m_parentHwnd)) {
        qWarning() << "[capture] no parent HWND";
        return false;
    }

    QString directory = m_shotsDir;
    if (directory.isEmpty())
        directory = QDir(QCoreApplication::applicationDirPath()).filePath(QStringLiteral("verify"));
    if (!QDir().mkpath(directory)) {
        qWarning() << "[capture] cannot create" << directory;
        return false;
    }

    DwmFlush();
    RECT wr{};
    GetWindowRect(m_parentHwnd, &wr);
    const QRect windowRect(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);

    const QImage image = captureWithPrintWindow(m_parentHwnd, windowRect);
    if (image.isNull()) {
        qWarning() << "[capture] PrintWindow returned no image";
        return false;
    }

    const QString path = QDir(directory).filePath(name + QStringLiteral(".png"));
    const bool saved = image.save(path);
    qInfo().noquote() << "[capture] PrintWindow ->" << path << image.size()
                      << (saved ? "OK" : "FAILED");
    return saved;
}

bool PreviewController::captureChild(const QString &name)
{
    if (!m_childHwnd || !IsWindow(m_childHwnd)) {
        qWarning() << "[capture] no child HWND";
        return false;
    }

    QString directory = m_shotsDir;
    if (directory.isEmpty())
        directory = QDir(QCoreApplication::applicationDirPath()).filePath(QStringLiteral("verify"));
    if (!QDir().mkpath(directory)) {
        qWarning() << "[capture] cannot create" << directory;
        return false;
    }

    DwmFlush();
    RECT cr{};
    GetWindowRect(m_childHwnd, &cr);
    const QRect childRect(cr.left, cr.top, cr.right - cr.left, cr.bottom - cr.top);

    const QImage image = captureWithPrintWindow(m_childHwnd, childRect);
    if (image.isNull()) {
        qWarning() << "[capture] child PrintWindow returned no image";
        return false;
    }

    const QString path = QDir(directory).filePath(name + QStringLiteral(".png"));
    const bool saved = image.save(path);
    qInfo().noquote() << "[capture] child PrintWindow ->" << path << image.size()
                      << (saved ? "OK" : "FAILED");
    return saved;
}

bool PreviewController::eventFilter(QObject *watched, QEvent *event)
{
    if (watched == m_window && event->type() == QEvent::Close) {
        qInfo() << "[preview] window Close event: tearing down before Qt destroys the parent";
        shutdown();
    }
    return QObject::eventFilter(watched, event);
}

void PreviewController::shutdown()
{
    if (m_shuttingDown)
        return;
    m_shuttingDown = true;

    m_trackTimer.stop();
    m_statsTimer.stop();

    // D3D swap chain + device first, then the child HWND, then Qt's window.
    m_renderer.stop();
    m_rendererStarted = false;
    destroyChildWindow();
    setActive(false);
    setStatusText(QStringLiteral("preview stopped"));

    if (m_window)
        m_window->removeEventFilter(this);
    m_window = nullptr;
    m_item = nullptr;
    m_attached = false;
    qInfo() << "[preview] shutdown complete (child and swap chain gone)";
}
