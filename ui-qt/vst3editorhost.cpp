#include "vst3editorhost.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QEvent>
#include <QFileInfo>
#include <QImage>
#include <QQuickItem>
#include <QQuickWindow>
#include <QScreen>
#include <QWindow>

#include <windows.h>
#include <dwmapi.h>

#include <algorithm>

namespace {

constexpr int kTrackIntervalMs = 16;
const wchar_t *kHostClass = L"FerrousVst3EditorHost";

HINSTANCE instanceHandle()
{
    return static_cast<HINSTANCE>(GetModuleHandleW(nullptr));
}

void registerHostClass()
{
    static bool registered = false;
    if (registered)
        return;
    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(WNDCLASSEXW);
    wc.style = CS_DBLCLKS;
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = instanceHandle();
    wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    wc.hbrBackground = CreateSolidBrush(RGB(16, 19, 24));
    wc.lpszClassName = kHostClass;
    const ATOM atom = RegisterClassExW(&wc);
    if (atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS)
        qWarning() << "[vst3] RegisterClassExW failed" << GetLastError();
    registered = true;
}

void addClipChildren(HWND hwnd)
{
    if (!hwnd || !IsWindow(hwnd))
        return;
    const LONG_PTR style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    if (!(style & WS_CLIPCHILDREN))
        SetWindowLongPtrW(hwnd, GWL_STYLE, style | WS_CLIPCHILDREN);
}

QImage printWindowImage(HWND hwnd, const QRect &rect)
{
    if (!hwnd || rect.width() <= 0 || rect.height() <= 0)
        return {};

    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = rect.width();
    info.bmiHeader.biHeight = -rect.height();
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

QString resolveShotPath(const QString &file, const QString &shotsDir)
{
    QString path = QFileInfo(file).isAbsolute()
        ? file
        : QDir(shotsDir.isEmpty() ? QCoreApplication::applicationDirPath() : shotsDir)
              .filePath(file);
    if (QFileInfo(path).suffix().isEmpty())
        path += QStringLiteral(".png");
    return path;
}

} // namespace

Vst3EditorHost::Vst3EditorHost(QObject *parent)
    : QObject(parent)
{
    m_trackTimer.setInterval(kTrackIntervalMs);
    m_trackTimer.setTimerType(Qt::PreciseTimer);
    connect(&m_trackTimer, &QTimer::timeout, this, &Vst3EditorHost::updateGeometry);
}

Vst3EditorHost::~Vst3EditorHost()
{
    shutdown();
}

bool Vst3EditorHost::floating() const
{
    return m_window && m_rootWindow && m_window != m_rootWindow;
}

void Vst3EditorHost::setCovered(bool covered)
{
    if (m_covered == covered)
        return;
    m_covered = covered;
    if (!m_open)
        return;
    qInfo().noquote() << "[vst3] airspace guard"
                      << (covered ? "hides the plugin editor" : "lets the plugin editor show");
    if (covered)
        returnFocusToQt();
    updateGeometry();
    emit stateChanged();
}

void Vst3EditorHost::attach(QObject *windowObject, QQuickItem *dockItem)
{
    if (m_attached)
        return;

    auto *window = qobject_cast<QQuickWindow *>(windowObject);
    if (!window || !dockItem) {
        qWarning() << "[vst3] attach() needs the ApplicationWindow and the editor placeholder";
        setStatus(QStringLiteral("attach failed: missing window or placeholder"));
        return;
    }

    m_rootWindow = window;
    m_dockItem = dockItem;
    m_attached = true;

    window->installEventFilter(this);
    bindWindow(dockItem->window());

    connect(dockItem, &QQuickItem::xChanged, this, &Vst3EditorHost::updateGeometry);
    connect(dockItem, &QQuickItem::yChanged, this, &Vst3EditorHost::updateGeometry);
    connect(dockItem, &QQuickItem::widthChanged, this, &Vst3EditorHost::updateGeometry);
    connect(dockItem, &QQuickItem::heightChanged, this, &Vst3EditorHost::updateGeometry);
    connect(dockItem, &QQuickItem::visibleChanged, this, &Vst3EditorHost::updateGeometry);
    connect(dockItem, &QQuickItem::windowChanged, this,
            [this](QQuickWindow *) { onDockWindowChanged(); });
    connect(qApp, &QCoreApplication::aboutToQuit, this, &Vst3EditorHost::shutdown);

    onDockWindowChanged();
    setStatus(QStringLiteral("editor placeholder attached"));
    qInfo().noquote() << "[vst3] editor placeholder attached" << dockItem->objectName();
    emit stateChanged();
}

void Vst3EditorHost::bindWindow(QQuickWindow *window)
{
    if (m_window) {
        m_window->removeEventFilter(this);
        disconnect(m_window, nullptr, this, nullptr);
    }
    m_window = window;
    if (!window)
        return;
    window->installEventFilter(this);
    connect(window, &QWindow::widthChanged, this, &Vst3EditorHost::updateGeometry);
    connect(window, &QWindow::heightChanged, this, &Vst3EditorHost::updateGeometry);
    connect(window, &QWindow::screenChanged, this, [this](QScreen *) {
        m_appliedDpr = 0.0; // force a set_dpi_scale on the next pass
        updateGeometry();
    });
    connect(window, &QWindow::visibilityChanged, this,
            [this](QWindow::Visibility) { updateGeometry(); });
}

void Vst3EditorHost::onDockWindowChanged()
{
    if (m_shuttingDown || !m_dockItem)
        return;

    QQuickWindow *newWindow = m_dockItem->window();
    if (newWindow != m_window)
        bindWindow(newWindow);

    if (!newWindow) {
        if (m_host)
            ShowWindow(static_cast<HWND>(m_host), SW_HIDE);
        return;
    }
    if (m_open) {
        ensureHostWindow(reinterpret_cast<void *>(static_cast<quintptr>(newWindow->winId())));
        m_appliedClipW = -1;
        m_appliedClipH = -1;
        qInfo().noquote() << "[vst3] dock moved to" << newWindow->title()
                          << "- host window follows";
    }
    updateGeometry();
}

void Vst3EditorHost::ensureHostWindow(void *parentHwnd)
{
    registerHostClass();
    HWND parent = static_cast<HWND>(parentHwnd);
    if (!parent || !IsWindow(parent)) {
        setStatus(QStringLiteral("editor parent window is not valid"));
        return;
    }

    if (!m_host) {
        const HWND host = CreateWindowExW(
            0, kHostClass, L"Ferrous VST3 editor",
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS, 0, 0, 16, 16, parent, nullptr,
            instanceHandle(), nullptr);
        if (!host) {
            setStatus(QStringLiteral("CreateWindowExW failed (%1)").arg(GetLastError()));
            qWarning() << "[vst3] CreateWindowExW failed" << GetLastError();
            return;
        }
        m_host = host;
        qInfo().noquote() << "[vst3] created editor host HWND"
                          << reinterpret_cast<quintptr>(host);
    } else if (static_cast<HWND>(m_parentHwnd) != parent) {
        SetParent(static_cast<HWND>(m_host), parent);
    }

    m_parentHwnd = parent;
    addClipChildren(parent);
}

bool Vst3EditorHost::openFor(FerrousVst3Plugin *plugin, int *code, QString *error)
{
    if (code)
        *code = FERROUS_VST3_E_INVALID;
    if (error)
        error->clear();

    closeEditor();
    if (!plugin) {
        if (error)
            *error = QStringLiteral("no plugin loaded");
        return false;
    }
    if (!m_api.complete()) {
        if (error)
            *error = QStringLiteral("the VST3 DLL did not resolve the editor entry points");
        return false;
    }
    if (!m_attached || !m_dockItem) {
        if (error)
            *error = QStringLiteral("the editor placeholder is not attached");
        return false;
    }

    QQuickWindow *window = m_dockItem->window();
    if (!window) {
        if (error)
            *error = QStringLiteral("the VST3 dock is not inside a window");
        return false;
    }
    ensureHostWindow(reinterpret_cast<void *>(static_cast<quintptr>(window->winId())));
    if (!m_host) {
        if (error)
            *error = QStringLiteral("could not create the editor host window");
        return false;
    }

    m_plugin = plugin;
    m_dpr = window->effectiveDevicePixelRatio();
    m_editorSize = QSize();
    m_lastRequested = QSize();
    m_lastApplied = QSize();
    m_appliedClipW = -1;
    m_appliedClipH = -1;
    m_viewReady = false;
    // No editor view exists yet: skip set_dpi_scale/set_size until open.
    m_appliedDpr = m_dpr;
    m_canResize = false;

    // The ABI expects a shown window before editor_open (the plugin queries the
    // client rect in attach()). Give it the placeholder rect first.
    ShowWindow(static_cast<HWND>(m_host), SW_SHOWNA);
    m_open = true; // updateGeometry needs the flag to position the host
    updateGeometry();

    FerrousVst3Size size{};
    const FerrousVst3Code rc = m_api.open(
        plugin, m_host, m_dpr, &Vst3EditorHost::resizeThunk, this, &size);
    if (code)
        *code = rc;
    if (rc != FERROUS_VST3_OK) {
        m_open = false;
        m_plugin = nullptr;
        ShowWindow(static_cast<HWND>(m_host), SW_HIDE);
        if (error)
            *error = QStringLiteral("editor_open returned %1").arg(rc);
        setStatus(QStringLiteral("editor open failed (%1)").arg(rc));
        qWarning().noquote() << "[vst3] editor_open failed" << rc;
        emit stateChanged();
        return false;
    }

    if (size.width > 0 && size.height > 0) {
        m_editorSize = QSize(size.width, size.height);
    } else if (m_api.getSize) {
        FerrousVst3Size queried{};
        if (m_api.getSize(m_plugin, &queried) == FERROUS_VST3_OK)
            m_editorSize = QSize(queried.width, queried.height);
    }
    m_canResize = m_api.canResize && m_api.canResize(plugin) != 0;
    m_appliedDpr = m_dpr;
    m_viewReady = true;

    m_trackTimer.start();
    updateGeometry();
    setStatus(QStringLiteral("editor open · %1x%2 px")
                  .arg(m_editorSize.width())
                  .arg(m_editorSize.height()));
    qInfo().noquote() << QStringLiteral("[vst3] editor opened %1x%2 device px | DPR %3 | "
                                       "resizable %4 | HWND %5")
                             .arg(m_editorSize.width())
                             .arg(m_editorSize.height())
                             .arg(m_dpr, 0, 'f', 2)
                             .arg(m_canResize ? "yes" : "no")
                             .arg(reinterpret_cast<quintptr>(m_host));
    emit stateChanged();
    return true;
}

void Vst3EditorHost::closeEditor()
{
    const bool wasOpen = m_open;
    m_trackTimer.stop();
    if (m_plugin && m_api.close) {
        const FerrousVst3Code rc = m_api.close(m_plugin);
        qInfo().noquote() << "[vst3] editor_close returned" << rc;
    }
    m_open = false;
    m_viewReady = false;
    m_plugin = nullptr;
    m_canResize = false;
    m_editorSize = QSize();
    m_lastRequested = QSize();
    if (m_host && IsWindow(static_cast<HWND>(m_host)))
        ShowWindow(static_cast<HWND>(m_host), SW_HIDE);
    if (wasOpen) {
        returnFocusToQt();
        setStatus(QStringLiteral("editor closed"));
        emit stateChanged();
    }
}

void Vst3EditorHost::resizeThunk(void *user, int32_t width, int32_t height)
{
    auto *self = static_cast<Vst3EditorHost *>(user);
    if (!self || self->m_shuttingDown)
        return;
    // Called from inside the plugin's own call stack. Queue the window change so
    // we never re-enter the plugin (or destroy it) from the callback.
    QMetaObject::invokeMethod(
        self,
        [self, width, height]() { self->applyPluginSize(width, height); },
        Qt::QueuedConnection);
}

void Vst3EditorHost::applyPluginSize(int width, int height)
{
    if (!m_open || !m_plugin || width <= 0 || height <= 0)
        return;
    m_editorSize = QSize(width, height);
    applyEditorSize();
    qInfo().noquote() << "[vst3] plugin requested editor resize"
                      << QStringLiteral("%1x%2 px").arg(width).arg(height);
}

void Vst3EditorHost::applyEditorSize()
{
    if (!m_host || !IsWindow(static_cast<HWND>(m_host)) || m_editorSize.isEmpty())
        return;
    const HWND host = static_cast<HWND>(m_host);
    const int width = std::max(1, m_editorSize.width());
    const int height = std::max(1, m_editorSize.height());
    const int x = m_pixelRect.x();
    const int y = m_pixelRect.y();
    SetWindowPos(host, HWND_TOP, x, y, width, height,
                 SWP_NOACTIVATE | SWP_SHOWWINDOW);

    // Clip the plugin surface to the placeholder: a fixed-size or minimum-size
    // editor can be larger than a narrow dock. Extra area must not cover the
    // surrounding QML.
    const int clipW = m_pixelRect.width() > 0
        ? std::min(width, m_pixelRect.width())
        : width;
    const int clipH = m_pixelRect.height() > 0
        ? std::min(height, m_pixelRect.height())
        : height;
    if (clipW != m_appliedClipW || clipH != m_appliedClipH) {
        HRGN region = CreateRectRgn(0, 0, std::max(1, clipW), std::max(1, clipH));
        if (region && !SetWindowRgn(host, region, TRUE)) {
            qWarning() << "[vst3] SetWindowRgn failed" << GetLastError();
            DeleteObject(region);
        }
        m_appliedClipW = clipW;
        m_appliedClipH = clipH;
    }
}

void Vst3EditorHost::updateGeometry()
{
    if (m_shuttingDown)
        return;
    if (!m_open || !m_plugin || !m_host || !m_dockItem) {
        if (m_host && IsWindow(static_cast<HWND>(m_host)) && m_open == false)
            ShowWindow(static_cast<HWND>(m_host), SW_HIDE);
        return;
    }

    if (m_dockItem->window() != m_window)
        onDockWindowChanged();
    if (m_shuttingDown)
        return;

    if (!shouldBeVisible()) {
        ShowWindow(static_cast<HWND>(m_host), SW_HIDE);
        return;
    }

    const QRectF sceneRect = m_dockItem->mapRectToScene(
        QRectF(0.0, 0.0, m_dockItem->width(), m_dockItem->height()));
    const qreal dpr = m_window->effectiveDevicePixelRatio();
    const QRect pixelRect(qRound(sceneRect.x() * dpr), qRound(sceneRect.y() * dpr),
                          qRound(sceneRect.width() * dpr),
                          qRound(sceneRect.height() * dpr));
    if (pixelRect.width() < 2 || pixelRect.height() < 2) {
        ShowWindow(static_cast<HWND>(m_host), SW_HIDE);
        return;
    }
    m_pixelRect = pixelRect;
    m_dpr = dpr;

    // Monitor/DPI change: tell the plugin, then re-read its size. A plugin that
    // cannot rescale keeps the size it had (E_UNSUPPORTED is expected).
    if (!qFuzzyCompare(dpr, m_appliedDpr)) {
        const FerrousVst3Code dpiRc = m_api.setDpiScale(m_plugin, dpr);
        qInfo().noquote() << QStringLiteral("[vst3] set_dpi_scale %1 -> rc %2")
                                 .arg(dpr, 0, 'f', 2)
                                 .arg(dpiRc);
        if (dpiRc == FERROUS_VST3_OK) {
            FerrousVst3Size size{};
            if (m_api.getSize && m_api.getSize(m_plugin, &size) == FERROUS_VST3_OK
                && size.width > 0 && size.height > 0) {
                m_editorSize = QSize(size.width, size.height);
            }
            m_lastRequested = QSize();
        } else if (dpiRc == FERROUS_VST3_E_UNSUPPORTED) {
            qInfo() << "[vst3] plugin does not support DPI rescaling; keeping its size";
        } else {
            qWarning() << "[vst3] set_dpi_scale failed" << dpiRc;
        }
        m_appliedDpr = dpr;
    }

    if (m_canResize) {
        const QSize desired(pixelRect.width(), pixelRect.height());
        if (desired != m_lastRequested) {
            FerrousVst3Size applied{};
            const FerrousVst3Code rc = m_api.setSize(
                m_plugin, desired.width(), desired.height(), &applied);
            if (rc == FERROUS_VST3_OK) {
                if (applied.width > 0 && applied.height > 0)
                    m_editorSize = QSize(applied.width, applied.height);
                m_lastRequested = desired;
                m_lastApplied = m_editorSize;
            } else if (rc == FERROUS_VST3_E_UNSUPPORTED
                       || rc == FERROUS_VST3_E_STATE) {
                // Fixed-size editor or already constrained: keep what we have.
                m_lastRequested = desired;
            } else {
                qWarning() << "[vst3] editor_set_size failed" << rc;
            }
        }
    } else if (m_editorSize.isEmpty() && m_viewReady && m_api.getSize) {
        FerrousVst3Size size{};
        if (m_api.getSize(m_plugin, &size) == FERROUS_VST3_OK)
            m_editorSize = QSize(size.width, size.height);
    }

    applyEditorSize();
    ShowWindow(static_cast<HWND>(m_host), SW_SHOWNA);
    updateTexts(pixelRect);
}

void Vst3EditorHost::updateTexts(const QRect &pixelRect)
{
    const QString size = QStringLiteral("editor %1×%2 px")
                             .arg(m_editorSize.width())
                             .arg(m_editorSize.height());
    const QString dpi = QStringLiteral("DPR %1").arg(m_dpr, 0, 'f', 2);
    const QString mapping = QStringLiteral("%1×%2 px @ (%3,%4) · %5")
                                .arg(pixelRect.width())
                                .arg(pixelRect.height())
                                .arg(pixelRect.x())
                                .arg(pixelRect.y())
                                .arg(dpi);
    bool changed = false;
    if (m_sizeText != size) {
        m_sizeText = size;
        changed = true;
    }
    if (m_dpiText != dpi) {
        m_dpiText = dpi;
        changed = true;
    }
    if (m_mappingText != mapping) {
        m_mappingText = mapping;
        changed = true;
    }
    if (changed)
        emit stateChanged();
}

bool Vst3EditorHost::shouldBeVisible() const
{
    if (!m_open || !m_host || !m_plugin)
        return false;
    if (!m_parentHwnd || !IsWindow(static_cast<HWND>(m_parentHwnd)))
        return false;
    if (!m_window || !m_window->isVisible())
        return false;
    if (m_window->visibility() == QWindow::Minimized
        || m_window->visibility() == QWindow::Hidden) {
        return false;
    }
    if (!m_dockItem || !m_dockItem->isVisible())
        return false;
    if (m_dockItem->width() < 1.0 || m_dockItem->height() < 1.0)
        return false;
    if (m_covered)
        return false;
    return true;
}

void Vst3EditorHost::returnFocusToQt()
{
    HWND focus = GetFocus();
    HWND parent = static_cast<HWND>(m_parentHwnd);
    if (!parent || !focus)
        return;
    if (focus == parent || IsChild(parent, focus)) {
        qInfo() << "[vst3] returning OS focus to the Qt top-level";
        SetFocus(parent);
    }
}

void Vst3EditorHost::shutdown()
{
    if (m_shuttingDown)
        return;
    m_shuttingDown = true;
    m_trackTimer.stop();
    closeEditor();

    if (m_window)
        m_window->removeEventFilter(this);
    if (m_rootWindow && m_rootWindow != m_window)
        m_rootWindow->removeEventFilter(this);

    if (m_host && IsWindow(static_cast<HWND>(m_host))) {
        DestroyWindow(static_cast<HWND>(m_host));
        qInfo().noquote() << "[vst3] destroyed editor host HWND";
    }
    m_host = nullptr;
    m_parentHwnd = nullptr;
    m_window = nullptr;
    m_rootWindow = nullptr;
    m_dockItem = nullptr;
    m_attached = false;
    m_open = false;
    m_covered = false;
}

bool Vst3EditorHost::eventFilter(QObject *watched, QEvent *event)
{
    if (event->type() == QEvent::Close && watched == m_rootWindow) {
        qInfo() << "[vst3] main window closing: closing the plugin editor first";
        closeEditor();
    } else if (event->type() == QEvent::MouseButtonPress) {
        HWND focus = GetFocus();
        HWND host = static_cast<HWND>(m_host);
        HWND parent = static_cast<HWND>(m_parentHwnd);
        if (host && focus && parent
            && (focus == host || IsChild(host, focus))) {
            qInfo() << "[vst3] QML press: returning OS focus to the Qt top-level";
            SetFocus(parent);
        }
    } else if (event->type() == QEvent::Hide || event->type() == QEvent::Show) {
        updateGeometry();
    }
    return QObject::eventFilter(watched, event);
}

void Vst3EditorHost::setStatus(const QString &status)
{
    if (m_status == status)
        return;
    m_status = status;
    qInfo().noquote() << "[vst3]" << status;
    emit stateChanged();
}

void Vst3EditorHost::refreshGeometry()
{
    if (m_open && !m_trackTimer.isActive())
        m_trackTimer.start();
    updateGeometry();
}

bool Vst3EditorHost::captureWindow(const QString &file)
{
    HWND parent = static_cast<HWND>(m_parentHwnd);
    if (!parent || !IsWindow(parent)) {
        qWarning() << "[vst3] capture: no parent HWND";
        return false;
    }
    DwmFlush();
    RECT wr{};
    GetWindowRect(parent, &wr);
    const QRect windowRect(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
    const QImage image = printWindowImage(parent, windowRect);
    if (image.isNull()) {
        qWarning() << "[vst3] capture: PrintWindow returned no image";
        return false;
    }
    const QString path = resolveShotPath(file, m_shotsDir);
    QDir().mkpath(QFileInfo(path).absolutePath());
    const bool saved = image.save(path);
    qInfo().noquote() << "[vst3] capture window ->" << QDir::toNativeSeparators(path)
                      << image.size() << (saved ? "OK" : "FAILED");
    return saved;
}

bool Vst3EditorHost::captureHost(const QString &file)
{
    HWND host = static_cast<HWND>(m_host);
    if (!host || !IsWindow(host)) {
        qWarning() << "[vst3] captureHost: no editor HWND";
        return false;
    }
    RECT wr{};
    GetWindowRect(host, &wr);
    const QRect rect(0, 0, wr.right - wr.left, wr.bottom - wr.top);
    const QImage image = printWindowImage(host, rect);
    if (image.isNull()) {
        qWarning() << "[vst3] captureHost: PrintWindow returned no image";
        return false;
    }
    const QString path = resolveShotPath(file, m_shotsDir);
    QDir().mkpath(QFileInfo(path).absolutePath());
    const bool saved = image.save(path);
    qInfo().noquote() << "[vst3] capture editor ->" << QDir::toNativeSeparators(path)
                      << image.size() << (saved ? "OK" : "FAILED");
    return saved;
}
