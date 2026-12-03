#include "previewcontroller.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QImage>
#include <QQuickItem>
#include <QQuickWindow>
#include <QScreen>
#include <QThread>

#include <cmath>

#include <dwmapi.h>
#include <windowsx.h>

namespace {

constexpr wchar_t kChildClassName[] = L"FerrousPreviewChildWindow";

LRESULT CALLBACK previewChildProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam)
{
    switch (message) {
    case WM_ERASEBKGND:
        return 1; // D3D owns the surface.
    case WM_LBUTTONDOWN:
        qInfo().noquote()
            << "[child] WM_LBUTTONDOWN at" << GET_X_LPARAM(lParam) << GET_Y_LPARAM(lParam)
            << "- the click never reaches Qt Quick / QML (airspace)";
        return 0;
    default:
        break;
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
}

QImage captureWithPrintWindow(HWND hwnd, const QRect &screenRect)
{
    if (!hwnd || screenRect.width() <= 0 || screenRect.height() <= 0) {
        return {};
    }

    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = screenRect.width();
    info.bmiHeader.biHeight = -screenRect.height(); // top-down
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
            image = QImage(static_cast<const uchar *>(bits), screenRect.width(),
                           screenRect.height(), screenRect.width() * 4,
                           QImage::Format_RGB32)
                        .copy();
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
    return image;
}

QImage captureScreenRect(const QRect &screenRect)
{
    if (screenRect.width() <= 0 || screenRect.height() <= 0) {
        return {};
    }

    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = screenRect.width();
    info.bmiHeader.biHeight = -screenRect.height();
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
        const BOOL ok = BitBlt(memoryDc, 0, 0, screenRect.width(), screenRect.height(),
                               screenDc, screenRect.x(), screenRect.y(), SRCCOPY);
        GdiFlush();
        if (ok) {
            image = QImage(static_cast<const uchar *>(bits), screenRect.width(),
                           screenRect.height(), screenRect.width() * 4,
                           QImage::Format_RGB32)
                        .copy();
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

void PreviewController::attach(QObject *windowObject, QQuickItem *item)
{
    if (m_attached) {
        return;
    }
    auto *window = qobject_cast<QQuickWindow *>(windowObject);
    if (!window || !item) {
        qWarning() << "[preview] attach() needs a QQuickWindow and the previewArea item";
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
        return;
    }

    m_lastHeartbeatNs = m_heartbeatClock.nsecsElapsed();
    m_trackTimer.start();
    m_statsTimer.start();
    updateGeometry();

    qInfo().noquote() << "[preview] attached to" << m_window->title()
                      << "parent HWND" << reinterpret_cast<quintptr>(m_parentHwnd);
}

void PreviewController::createChildWindow()
{
    if (!m_window) {
        return;
    }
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

    m_childHwnd = CreateWindowExW(
        0, kChildClassName, L"Ferrous native preview child",
        WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS, 0, 0, 1, 1, m_parentHwnd, nullptr,
        GetModuleHandleW(nullptr), nullptr);
    if (!m_childHwnd) {
        qWarning() << "[preview] CreateWindowExW failed" << GetLastError();
        return;
    }

    qInfo().noquote() << "[preview] created child HWND"
                      << reinterpret_cast<quintptr>(m_childHwnd) << "as WS_CHILD";
}

void PreviewController::destroyChildWindow()
{
    if (m_childHwnd) {
        if (IsWindow(m_childHwnd)) {
            ShowWindow(m_childHwnd, SW_HIDE);
            DestroyWindow(m_childHwnd);
        }
        qInfo().noquote() << "[preview] destroyed child HWND";
        m_childHwnd = nullptr;
    }
    m_childShown = false;
}

void PreviewController::updateGeometry()
{
    if (m_shuttingDown || !m_window || !m_item || !m_childHwnd) {
        return;
    }
    if (!IsWindow(m_childHwnd) || !IsWindow(m_parentHwnd)) {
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
            qInfo() << "[preview] hidden (window/item not visible)";
        }
        m_renderer.setPaused(true);
        return;
    }

    const QRectF sceneRect = m_item->mapRectToScene(
        QRectF(0.0, 0.0, m_item->width(), m_item->height()));
    const qreal dpr = m_window->effectiveDevicePixelRatio();
    const QRect pixelRect(std::lround(sceneRect.x() * dpr),
                          std::lround(sceneRect.y() * dpr),
                          std::lround(sceneRect.width() * dpr),
                          std::lround(sceneRect.height() * dpr));

    if (pixelRect.width() < 2 || pixelRect.height() < 2) {
        if (m_childShown) {
            ShowWindow(m_childHwnd, SW_HIDE);
            m_childShown = false;
        }
        m_renderer.setPaused(true);
        return;
    }

    const int radiusPx = qMax(2, qRound(15.0 * dpr));
    const bool geometryChanged = pixelRect != m_lastPixelRect;
    const bool radiusChanged = radiusPx != m_lastRadiusPx;

    if (geometryChanged || radiusChanged) {
        if (m_rendererStarted && geometryChanged) {
            m_renderer.resize(pixelRect.width(), pixelRect.height());
        }
        SetWindowPos(m_childHwnd, HWND_TOP, pixelRect.x(), pixelRect.y(),
                     pixelRect.width(), pixelRect.height(),
                     SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        if (radiusChanged || geometryChanged) {
            HRGN region = CreateRoundRectRgn(0, 0, pixelRect.width() + 1,
                                             pixelRect.height() + 1, radiusPx * 2,
                                             radiusPx * 2);
            if (region) {
                if (!SetWindowRgn(m_childHwnd, region, TRUE)) {
                    DeleteObject(region);
                }
            }
        }
        m_lastPixelRect = pixelRect;
        m_lastRadiusPx = radiusPx;
    }

    if (!m_childShown) {
        ShowWindow(m_childHwnd, SW_SHOWNOACTIVATE);
        m_childShown = true;
        qInfo().noquote() << "[preview] shown at" << pixelRect;
    }

    if (!m_rendererStarted) {
        m_rendererStarted =
            m_renderer.start(m_childHwnd, pixelRect.width(), pixelRect.height());
        if (!m_rendererStarted) {
            qWarning() << "[preview] renderer start failed";
        }
    }
    if (m_rendererStarted) {
        m_renderer.setPaused(false);
    }

    const QString text = QStringLiteral("item %1x%2 logical @ (%3,%4) | DPR %5 | child %6x%7 px @ (%8,%9) | radius %10 px")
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
    if (text != m_mappingText) {
        setMappingText(text);
    }
}

void PreviewController::setMappingText(const QString &text)
{
    m_mappingText = text;
    emit statsChanged();
}

void PreviewController::onTrackTick()
{
    const qint64 now = m_heartbeatClock.nsecsElapsed();
    if (m_lastHeartbeatNs > 0 && !m_inCapture) {
        const double gapMs = static_cast<double>(now - m_lastHeartbeatNs) / 1.0e6;
        if (gapMs > m_uiMaxGapMs && gapMs < 2000.0) {
            m_uiMaxGapMs = gapMs;
        }
    }
    m_lastHeartbeatNs = now;
    updateGeometry();
}

void PreviewController::onStatsTick()
{
    m_fps = m_renderer.fps();
    m_rendererInfo = m_renderer.info();

    RECT childRect{};
    if (m_childHwnd && IsWindow(m_childHwnd)) {
        GetWindowRect(m_childHwnd, &childRect);
    }

    qInfo().noquote()
        << QStringLiteral("[stats] childFPS=%1 frames=%2 uiMaxGap=%3ms dpr=%4 "
                          "childScreen=(%5,%6 %7x%8)")
               .arg(m_fps, 0, 'f', 2)
               .arg(m_renderer.frames())
               .arg(m_uiMaxGapMs, 0, 'f', 1)
               .arg(m_window ? m_window->effectiveDevicePixelRatio() : 0.0, 0, 'f', 3)
               .arg(childRect.left)
               .arg(childRect.top)
               .arg(childRect.right - childRect.left)
               .arg(childRect.bottom - childRect.top);

    qInfo().noquote() << "[stats] mapping:" << m_mappingText;
    emit statsChanged();
}

bool PreviewController::capture(const QString &name)
{
    if (!m_window || !IsWindow(m_parentHwnd)) {
        qWarning() << "[capture] no parent HWND";
        return false;
    }

    QString directory = m_shotsDir;
    if (directory.isEmpty()) {
        directory = QDir::current().filePath(QStringLiteral("shots"));
    }
    if (!QDir().mkpath(directory)) {
        qWarning() << "[capture] cannot create" << directory;
        return false;
    }

    m_inCapture = true;
    DwmFlush();

    RECT wr{};
    GetWindowRect(m_parentHwnd, &wr);
    const QRect windowRect(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);

    bool saved = false;
    const QImage printWindow = captureWithPrintWindow(m_parentHwnd, windowRect);
    if (!printWindow.isNull()) {
        const QString path = QDir(directory).filePath(name + QStringLiteral("_printwindow.png"));
        saved = printWindow.save(path) || saved;
        qInfo().noquote() << "[capture] PrintWindow ->" << path << printWindow.size();
    } else {
        qWarning() << "[capture] PrintWindow returned no image";
    }

    const QImage screen = captureScreenRect(windowRect);
    if (!screen.isNull()) {
        const QString path = QDir(directory).filePath(name + QStringLiteral("_screen.png"));
        saved = screen.save(path) || saved;
        qInfo().noquote() << "[capture] screen ->" << path << screen.size();
    }

    if (m_childHwnd && IsWindow(m_childHwnd)) {
        RECT cr{};
        GetWindowRect(m_childHwnd, &cr);
        const QRect childRect(cr.left, cr.top, cr.right - cr.left, cr.bottom - cr.top);
        const QImage childScreen = captureScreenRect(childRect);
        if (!childScreen.isNull()) {
            const QString path =
                QDir(directory).filePath(name + QStringLiteral("_child_screen.png"));
            saved = childScreen.save(path) || saved;
            qInfo().noquote() << "[capture] child screen ->" << path << childScreen.size();
        }
        const QImage childPrint = captureWithPrintWindow(m_childHwnd, childRect);
        if (!childPrint.isNull()) {
            const QString path =
                QDir(directory).filePath(name + QStringLiteral("_child_printwindow.png"));
            saved = childPrint.save(path) || saved;
            qInfo().noquote() << "[capture] child PrintWindow ->" << path
                              << childPrint.size();
        }
    }

    m_inCapture = false;
    m_lastHeartbeatNs = m_heartbeatClock.nsecsElapsed();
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
    if (m_shuttingDown) {
        return;
    }
    m_shuttingDown = true;

    m_trackTimer.stop();
    m_statsTimer.stop();

    // D3D swap chain + device first, then the child HWND, then Qt's window.
    m_renderer.stop();
    m_rendererStarted = false;
    destroyChildWindow();

    if (m_window) {
        m_window->removeEventFilter(this);
    }
    m_window = nullptr;
    m_item = nullptr;
    qInfo() << "[preview] shutdown complete (child and swap chain gone)";
}
