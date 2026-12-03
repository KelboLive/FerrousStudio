#include "webviewhost.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QEvent>
#include <QFileInfo>
#include <QImage>
#include <QQuickItem>
#include <QQuickWindow>
#include <QStandardPaths>
#include <QUrl>
#include <QWindow>
#include <QtMath>

#include <dwmapi.h>
#include <objbase.h>

#include <algorithm>

namespace {

constexpr int kTrackIntervalMs = 16;
constexpr int kRevealDelayMs = 180;
constexpr int kDefaultRadius = 10;

QString hrText(HRESULT hr)
{
    return QStringLiteral("0x%1").arg(static_cast<quint32>(hr), 8, 16, QLatin1Char('0'));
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

} // namespace

WebViewHost::WebViewHost(QObject *parent)
    : QObject(parent)
{
    m_trackTimer.setInterval(kTrackIntervalMs);
    m_trackTimer.setTimerType(Qt::PreciseTimer);
    connect(&m_trackTimer, &QTimer::timeout, this, &WebViewHost::updateGeometry);
}

WebViewHost::~WebViewHost()
{
    shutdown();
}

bool WebViewHost::floating() const
{
    return m_window && m_rootWindow && m_window != m_rootWindow;
}

void WebViewHost::setUserDataDir(const QString &dir)
{
    if (m_started)
        return;
    m_userDataDir = dir;
}

void WebViewHost::setCovered(bool covered)
{
    if (m_covered == covered)
        return;
    m_covered = covered;
    emit coveredChanged();
    qInfo().noquote() << "[browser] airspace guard"
                      << (covered ? "hides the native page" : "lets the native page show");
    updateGeometry();
}

void WebViewHost::attach(QObject *windowObject, QQuickItem *dockItem)
{
    if (m_attached)
        return;

    auto *window = qobject_cast<QQuickWindow *>(windowObject);
    if (!window || !dockItem) {
        qWarning() << "[browser] attach() needs the ApplicationWindow and the dock placeholder";
        setStatus(QStringLiteral("attach failed: missing window or placeholder"));
        return;
    }

    m_rootWindow = window;
    m_dockItem = dockItem;
    m_attached = true;

    window->installEventFilter(this);
    bindWindow(dockItem->window());

    connect(dockItem, &QQuickItem::xChanged, this, &WebViewHost::updateGeometry);
    connect(dockItem, &QQuickItem::yChanged, this, &WebViewHost::updateGeometry);
    connect(dockItem, &QQuickItem::widthChanged, this, &WebViewHost::updateGeometry);
    connect(dockItem, &QQuickItem::heightChanged, this, &WebViewHost::updateGeometry);
    connect(dockItem, &QQuickItem::visibleChanged, this, [this] {
        if (m_dockItem && m_dockItem->isVisible()) {
            ensureStarted();
            if (!m_trackTimer.isActive())
                m_trackTimer.start();
        }
        updateGeometry();
        if (m_dockItem && !m_dockItem->isVisible())
            m_trackTimer.stop();
    });
    connect(dockItem, &QQuickItem::windowChanged, this,
            [this](QQuickWindow *) { onDockWindowChanged(); });
    connect(qApp, &QCoreApplication::aboutToQuit, this, &WebViewHost::shutdown);

    // Resolve the current top-level now (the item may already have a window).
    onDockWindowChanged();
    if (dockItem->isVisible())
        m_trackTimer.start();
    updateGeometry();

    qInfo().noquote() << "[browser] attached to" << window->title() << "placeholder"
                      << dockItem->objectName();
    if (dockItem->isVisible())
        ensureStarted();
}

void WebViewHost::bindWindow(QQuickWindow *window)
{
    if (m_window && m_window != m_rootWindow) {
        m_window->removeEventFilter(this);
        disconnect(m_window, nullptr, this, nullptr);
    }
    m_window = window;
    if (!window)
        return;
    if (window != m_rootWindow) {
        window->installEventFilter(this);
        connect(window, &QWindow::widthChanged, this, &WebViewHost::updateGeometry);
        connect(window, &QWindow::heightChanged, this, &WebViewHost::updateGeometry);
        connect(window, &QWindow::screenChanged, this,
                [this](QScreen *) { updateGeometry(); });
        connect(window, &QWindow::visibilityChanged, this,
                [this](QWindow::Visibility) { updateGeometry(); });
    }
}

void WebViewHost::onDockWindowChanged()
{
    if (m_shuttingDown || !m_dockItem)
        return;

    QQuickWindow *newWindow = m_dockItem->window();
    if (newWindow != m_window)
        bindWindow(newWindow);

    if (!newWindow) {
        if (m_controller)
            m_controller->put_IsVisible(FALSE);
        setPageVisible(false);
        return;
    }

    HWND newParent = reinterpret_cast<HWND>(static_cast<quintptr>(newWindow->winId()));
    if (!newParent) {
        setStatus(QStringLiteral("browser window has no native handle"));
        return;
    }

    if (m_controller && newParent != m_parentHwnd) {
        qInfo().noquote() << "[browser] dock moved to another window; reparenting native page";
        m_controller->put_IsVisible(FALSE);
        setPageVisible(false);
        const HRESULT hr = m_controller->put_ParentWindow(newParent);
        if (FAILED(hr)) {
            m_floatingBlocked = true;
            setStatus(QStringLiteral("page hidden: reparent failed (%1)").arg(hrText(hr)));
            qWarning().noquote() << "[browser] put_ParentWindow failed:" << hrText(hr)
                                 << "- hiding the page while floating";
            emit statsChanged();
            return;
        }
        m_floatingBlocked = false;
    } else if (m_controller) {
        // Re-docked back to the original parent (or the page was never
        // reparented): clear a previous floating fallback.
        m_floatingBlocked = false;
    }

    m_parentHwnd = newParent;
    addClipChildren(m_parentHwnd);
    m_regionHwnd = nullptr;
    m_appliedPixelRect = QRect();
    m_appliedRadiusPx = -1;
    locateWebViewHwnd();
    if (m_controller3)
        m_controller3->put_RasterizationScale(newWindow->effectiveDevicePixelRatio());
    emit statsChanged();
    updateGeometry();
}

void WebViewHost::addClipChildren(HWND hwnd)
{
    if (!hwnd || !IsWindow(hwnd))
        return;
    const LONG_PTR style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    if (!(style & WS_CLIPCHILDREN))
        SetWindowLongPtrW(hwnd, GWL_STYLE, style | WS_CLIPCHILDREN);
}

void WebViewHost::ensureStarted()
{
    if (m_started || m_shuttingDown || !m_attached)
        return;
    m_started = true;
    createEnvironment();
}

void WebViewHost::createEnvironment()
{
    LPWSTR version = nullptr;
    const HRESULT versionHr = GetAvailableCoreWebView2BrowserVersionString(nullptr, &version);
    if (SUCCEEDED(versionHr) && version) {
        m_runtimeVersion = QString::fromWCharArray(version);
        CoTaskMemFree(version);
    } else {
        m_runtimeVersion = QStringLiteral("<none: %1>").arg(hrText(versionHr));
    }
    qInfo().noquote() << "[browser] Evergreen runtime:" << m_runtimeVersion;
    emit statsChanged();

    if (m_runtimeVersion.startsWith(QLatin1Char('<'))) {
        setStatus(QStringLiteral("WebView2 Runtime not found (Evergreen)"));
        qCritical() << "[browser] install the Microsoft Edge WebView2 Evergreen Runtime";
        return;
    }

    setStatus(QStringLiteral("creating WebView2 environment..."));
    if (m_userDataDir.isEmpty()) {
        m_userDataDir =
            QDir(QStandardPaths::writableLocation(QStandardPaths::AppDataLocation))
                .filePath(QStringLiteral("webview2-profile"));
    }
    QDir().mkpath(m_userDataDir);
    m_webDir = QDir(QCoreApplication::applicationDirPath())
                   .absoluteFilePath(QStringLiteral("web"));

    using Handler = ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler;
    const HRESULT hr = CreateCoreWebView2EnvironmentWithOptions(
        nullptr, m_userDataDir.toStdWString().c_str(), nullptr,
        Microsoft::WRL::Callback<Handler>(
            [this](HRESULT result, ICoreWebView2Environment *environment) -> HRESULT {
                onEnvironmentCreated(result, environment);
                return S_OK;
            })
            .Get());
    if (FAILED(hr)) {
        setStatus(QStringLiteral("environment creation failed: %1").arg(hrText(hr)));
        qCritical().noquote() << "[browser] CreateCoreWebView2EnvironmentWithOptions failed:"
                              << hrText(hr);
    }
}

void WebViewHost::onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *environment)
{
    if (m_shuttingDown || FAILED(result) || !environment) {
        if (!m_shuttingDown && FAILED(result)) {
            setStatus(QStringLiteral("environment failed: %1").arg(hrText(result)));
            qCritical().noquote() << "[browser] environment failed:" << hrText(result);
        }
        return;
    }
    m_environment = environment;
    qInfo().noquote() << "[browser] environment ready (profile" << m_userDataDir << ")";
    setStatus(QStringLiteral("creating WebView2 controller..."));

    if (!m_parentHwnd || !IsWindow(m_parentHwnd)) {
        setStatus(QStringLiteral("browser parent window is not valid"));
        return;
    }

    using Handler = ICoreWebView2CreateCoreWebView2ControllerCompletedHandler;
    const HRESULT hr = m_environment->CreateCoreWebView2Controller(
        m_parentHwnd,
        Microsoft::WRL::Callback<Handler>(
            [this](HRESULT controllerResult,
                   ICoreWebView2Controller *controller) -> HRESULT {
                onControllerCreated(controllerResult, controller);
                return S_OK;
            })
            .Get());
    if (FAILED(hr)) {
        setStatus(QStringLiteral("controller creation failed: %1").arg(hrText(hr)));
        qCritical().noquote() << "[browser] CreateCoreWebView2Controller failed:" << hrText(hr);
    }
}

void WebViewHost::onControllerCreated(HRESULT result, ICoreWebView2Controller *controller)
{
    if (m_shuttingDown) {
        if (controller)
            controller->Close();
        return;
    }
    if (FAILED(result) || !controller) {
        setStatus(QStringLiteral("controller failed: %1").arg(hrText(result)));
        qCritical().noquote() << "[browser] controller failed:" << hrText(result);
        return;
    }

    m_controller = controller;
    m_controller->put_IsVisible(FALSE);
    if (FAILED(m_controller->get_CoreWebView2(m_webview.GetAddressOf())) || !m_webview) {
        setStatus(QStringLiteral("controller has no CoreWebView2"));
        return;
    }

    Microsoft::WRL::ComPtr<ICoreWebView2Controller2> controller2;
    if (SUCCEEDED(m_controller.As(&controller2))) {
        const COREWEBVIEW2_COLOR dark{0xFF, 0x14, 0x15, 0x1A};
        controller2->put_DefaultBackgroundColor(dark);
    }

    if (SUCCEEDED(m_controller.As(&m_controller3)) && m_window) {
        m_controller3->put_ShouldDetectMonitorScaleChanges(FALSE);
        m_appliedDpr = m_window->effectiveDevicePixelRatio();
        m_controller3->put_RasterizationScale(m_appliedDpr);
    }

    Microsoft::WRL::ComPtr<ICoreWebView2Settings> settings;
    if (SUCCEEDED(m_webview->get_Settings(settings.GetAddressOf())) && settings) {
        settings->put_IsStatusBarEnabled(FALSE);
        settings->put_AreDevToolsEnabled(FALSE);
        settings->put_AreDefaultContextMenusEnabled(FALSE);
        settings->put_IsZoomControlEnabled(FALSE);
    }

    EventRegistrationToken navigationToken{};
    m_webview->add_NavigationCompleted(
        Microsoft::WRL::Callback<ICoreWebView2NavigationCompletedEventHandler>(
            [this](ICoreWebView2 *, ICoreWebView2NavigationCompletedEventArgs *args)
                -> HRESULT {
                BOOL success = FALSE;
                if (args)
                    args->get_IsSuccess(&success);
                onNavigationCompleted(success != FALSE);
                return S_OK;
            })
            .Get(),
        &navigationToken);

    EventRegistrationToken sourceToken{};
    m_webview->add_SourceChanged(
        Microsoft::WRL::Callback<ICoreWebView2SourceChangedEventHandler>(
            [this](ICoreWebView2 *sender, ICoreWebView2SourceChangedEventArgs *)
                -> HRESULT {
                LPWSTR source = nullptr;
                if (sender && SUCCEEDED(sender->get_Source(&source)) && source) {
                    onSourceChanged(QString::fromWCharArray(source));
                    CoTaskMemFree(source);
                }
                return S_OK;
            })
            .Get(),
        &sourceToken);

    EventRegistrationToken historyToken{};
    m_webview->add_HistoryChanged(
        Microsoft::WRL::Callback<ICoreWebView2HistoryChangedEventHandler>(
            [this](ICoreWebView2 *, IUnknown *) -> HRESULT {
                updateHistoryState();
                return S_OK;
            })
            .Get(),
        &historyToken);

    EventRegistrationToken focusToken{};
    m_controller->add_GotFocus(
        Microsoft::WRL::Callback<ICoreWebView2FocusChangedEventHandler>(
            [this](ICoreWebView2Controller *, IUnknown *) -> HRESULT {
                if (m_window) {
                    QQuickItem *active = m_window->activeFocusItem();
                    if (active)
                        active->setFocus(false);
                }
                if (m_dockItem && m_dockItem->hasActiveFocus())
                    m_dockItem->setFocus(false);
                return S_OK;
            })
            .Get(),
        &focusToken);

    EventRegistrationToken processFailedToken{};
    m_webview->add_ProcessFailed(
        Microsoft::WRL::Callback<ICoreWebView2ProcessFailedEventHandler>(
            [](ICoreWebView2 *, ICoreWebView2ProcessFailedEventArgs *args) -> HRESULT {
                COREWEBVIEW2_PROCESS_FAILED_KIND kind =
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                if (args)
                    args->get_ProcessFailedKind(&kind);
                qWarning() << "[browser] WebView2 process failed, kind" << int(kind);
                return S_OK;
            })
            .Get(),
        &processFailedToken);

    m_regionHwnd = nullptr;
    m_appliedPixelRect = QRect();
    m_appliedRadiusPx = -1;
    updateGeometry();
    locateWebViewHwnd();

    // A bundled, virtual-host-served page keeps the first run deterministic and
    // offline-safe. Any URL typed in the address bar replaces it.
    QString target = m_pendingUrl;
    const QString localPage = QDir(m_webDir).absoluteFilePath(QStringLiteral("browser-home.html"));
    if (target.isEmpty() && QFileInfo::exists(localPage)) {
        Microsoft::WRL::ComPtr<ICoreWebView2_3> webview3;
        if (SUCCEEDED(m_webview.As(&webview3))
            && SUCCEEDED(webview3->SetVirtualHostNameToFolderMapping(
                L"ferrous.local", m_webDir.toStdWString().c_str(),
                COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW))) {
            target = QStringLiteral("https://ferrous.local/browser-home.html");
        } else {
            target = QUrl::fromLocalFile(localPage).toString();
        }
    }
    if (target.isEmpty())
        target = QStringLiteral("https://example.com/");

    m_url = target;
    m_pendingUrl.clear();
    emit urlChanged();
    setStatus(QStringLiteral("loading %1").arg(target));

    const HRESULT navHr = m_webview->Navigate(target.toStdWString().c_str());
    if (FAILED(navHr)) {
        setStatus(QStringLiteral("navigate failed: %1").arg(hrText(navHr)));
        qCritical().noquote() << "[browser] Navigate failed:" << hrText(navHr);
    }
    emit statsChanged();
}

void WebViewHost::onNavigationCompleted(bool success)
{
    m_ready = success;
    updateHistoryState();

    LPWSTR source = nullptr;
    if (m_webview && SUCCEEDED(m_webview->get_Source(&source)) && source) {
        m_url = QString::fromWCharArray(source);
        CoTaskMemFree(source);
        emit urlChanged();
    }

    locateWebViewHwnd();
    setStatus(success ? QStringLiteral("page ready: %1").arg(m_url)
                      : QStringLiteral("navigation failed: %1").arg(m_url));
    qInfo().noquote() << "[browser] navigation" << (success ? "completed" : "failed")
                      << "for" << m_url;

    if (m_shuttingDown)
        return;

    if (m_revealReady) {
        updateGeometry();
        return;
    }
    // The host surface is white before the first paint. Revealing only after
    // navigation plus a short paint delay avoided the flash in the spike.
    QTimer::singleShot(kRevealDelayMs, this, [this] {
        if (m_shuttingDown)
            return;
        m_revealReady = true;
        updateGeometry();
    });
}

void WebViewHost::onSourceChanged(const QString &source)
{
    if (source.isEmpty() || source == m_url)
        return;
    m_url = source;
    emit urlChanged();
    emit statsChanged();
}

void WebViewHost::updateHistoryState()
{
    if (!m_webview)
        return;
    BOOL canBack = FALSE;
    BOOL canForward = FALSE;
    m_webview->get_CanGoBack(&canBack);
    m_webview->get_CanGoForward(&canForward);
    const bool back = canBack != FALSE;
    const bool forward = canForward != FALSE;
    if (back == m_canGoBack && forward == m_canGoForward)
        return;
    m_canGoBack = back;
    m_canGoForward = forward;
    emit statsChanged();
}

bool WebViewHost::shouldBeVisible() const
{
    if (!m_parentHwnd || !IsWindow(m_parentHwnd))
        return false;
    if (!m_window || !m_window->isVisible())
        return false;
    if (m_window->visibility() == QWindow::Minimized
        || m_window->visibility() == QWindow::Hidden)
        return false;
    if (!m_dockItem || !m_dockItem->isVisible())
        return false;
    if (m_dockItem->width() < 1.0 || m_dockItem->height() < 1.0)
        return false;
    if (!m_revealReady || m_covered || m_floatingBlocked)
        return false;
    return true;
}

void WebViewHost::updateGeometry()
{
    if (m_shuttingDown || !m_dockItem)
        return;

    if (m_dockItem->window() != m_window) {
        onDockWindowChanged();
        if (m_shuttingDown)
            return;
    }

    const bool show = shouldBeVisible() && m_controller != nullptr;
    if (!show) {
        const bool wasVisible = m_pageVisible;
        if (m_controller && wasVisible)
            m_controller->put_IsVisible(FALSE);
        if (!shouldBeVisible() && wasVisible)
            returnFocusToQt();
        setPageVisible(false);
        return;
    }

    const QRectF sceneRect = m_dockItem->mapRectToScene(
        QRectF(0.0, 0.0, m_dockItem->width(), m_dockItem->height()));
    const qreal dpr = m_window->effectiveDevicePixelRatio();
    const QRect pixelRect(qRound(sceneRect.x() * dpr), qRound(sceneRect.y() * dpr),
                          qRound(sceneRect.width() * dpr),
                          qRound(sceneRect.height() * dpr));
    if (pixelRect.width() < 2 || pixelRect.height() < 2) {
        if (m_pageVisible)
            m_controller->put_IsVisible(FALSE);
        setPageVisible(false);
        return;
    }

    qreal radius = m_dockItem->property("cornerRadius").toReal();
    if (!(radius > 0.0))
        radius = kDefaultRadius;
    const int radiusPx = std::max(2, qRound(radius * dpr));

    m_targetPixelRect = pixelRect;
    m_radiusPx = radiusPx;

    if (m_controller3 && !qFuzzyCompare(dpr, m_appliedDpr)) {
        m_controller3->put_RasterizationScale(dpr);
        m_appliedDpr = dpr;
    }

    if (pixelRect != m_appliedPixelRect || radiusPx != m_appliedRadiusPx) {
        const RECT bounds{pixelRect.x(), pixelRect.y(), pixelRect.right() + 1,
                          pixelRect.bottom() + 1};
        const HRESULT hr = m_controller->put_Bounds(bounds);
        if (FAILED(hr))
            qWarning().noquote() << "[browser] put_Bounds failed:" << hrText(hr);
        applyRoundedRegion(pixelRect.width(), pixelRect.height(), radiusPx);
        if (m_regionHwnd) {
            SetWindowPos(m_regionHwnd, HWND_TOP, 0, 0, 0, 0,
                         SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        m_appliedPixelRect = pixelRect;
        m_appliedRadiusPx = radiusPx;
        qInfo().noquote()
            << QStringLiteral("[browser] geometry %1x%2 px @ (%3,%4) | DPR %5 | radius %6")
                   .arg(pixelRect.width())
                   .arg(pixelRect.height())
                   .arg(pixelRect.x())
                   .arg(pixelRect.y())
                   .arg(dpr, 0, 'f', 2)
                   .arg(radiusPx);
    }

    if (!m_pageVisible) {
        m_controller->put_IsVisible(TRUE);
        setPageVisible(true);
    }

    const QString mapping =
        QStringLiteral("%1x%2 px @ (%3,%4) · DPR %5 · r%6")
            .arg(pixelRect.width())
            .arg(pixelRect.height())
            .arg(pixelRect.x())
            .arg(pixelRect.y())
            .arg(dpr, 0, 'f', 2)
            .arg(radiusPx);
    if (mapping != m_mappingText) {
        m_mappingText = mapping;
        emit statsChanged();
    }
}

void WebViewHost::applyRoundedRegion(int width, int height, int radiusPx)
{
    if (!m_regionHwnd || !IsWindow(m_regionHwnd))
        locateWebViewHwnd();
    if (!m_regionHwnd || !IsWindow(m_regionHwnd))
        return;
    HRGN region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radiusPx * 2, radiusPx * 2);
    if (region && !SetWindowRgn(m_regionHwnd, region, TRUE)) {
        qWarning() << "[browser] SetWindowRgn failed" << GetLastError();
        DeleteObject(region);
    }
}

void WebViewHost::locateWebViewHwnd()
{
    m_regionHwnd = nullptr;
    if (!m_parentHwnd || !IsWindow(m_parentHwnd))
        return;
    EnumChildWindows(
        m_parentHwnd,
        [](HWND hwnd, LPARAM lp) -> BOOL {
            auto *self = reinterpret_cast<WebViewHost *>(lp);
            wchar_t className[256]{};
            GetClassNameW(hwnd, className, 256);
            if (!self->m_regionHwnd && wcsstr(className, L"Chrome_WidgetWin"))
                self->m_regionHwnd = hwnd;
            return TRUE;
        },
        reinterpret_cast<LPARAM>(this));
    if (m_regionHwnd) {
        qInfo().noquote() << "[browser] clipping host HWND"
                          << reinterpret_cast<quintptr>(m_regionHwnd);
    }
}

void WebViewHost::returnFocusToQt()
{
    HWND focus = GetFocus();
    if (!m_parentHwnd || !focus)
        return;
    if (focus == m_parentHwnd || IsChild(m_parentHwnd, focus)) {
        qInfo() << "[browser] returning OS focus to the Qt top-level";
        SetFocus(m_parentHwnd);
    }
}

void WebViewHost::navigate(const QString &text)
{
    QString trimmed = text.trimmed();
    if (trimmed.isEmpty())
        return;
    if (!trimmed.contains(QLatin1String("://")))
        trimmed.prepend(QLatin1String("https://"));
    const QUrl url(trimmed);
    if (!url.isValid()) {
        setStatus(QStringLiteral("invalid URL: %1").arg(text));
        return;
    }
    const QString target = url.toString();
    m_pendingUrl = target;
    if (m_webview) {
        setStatus(QStringLiteral("loading %1").arg(target));
        const HRESULT hr = m_webview->Navigate(target.toStdWString().c_str());
        if (FAILED(hr)) {
            setStatus(QStringLiteral("navigate failed: %1").arg(hrText(hr)));
            return;
        }
        m_url = target;
        emit urlChanged();
    } else {
        ensureStarted();
    }
}

void WebViewHost::reload()
{
    if (m_webview)
        m_webview->Reload();
}

void WebViewHost::goBack()
{
    if (m_webview)
        m_webview->GoBack();
}

void WebViewHost::goForward()
{
    if (m_webview)
        m_webview->GoForward();
}

void WebViewHost::focusWeb()
{
    if (m_controller)
        m_controller->MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
}

bool WebViewHost::capture(const QString &file)
{
    if (!m_parentHwnd || !IsWindow(m_parentHwnd)) {
        qWarning() << "[browser] capture: no parent HWND";
        return false;
    }
    DwmFlush();
    RECT wr{};
    GetWindowRect(m_parentHwnd, &wr);
    const QRect windowRect(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);
    const QImage image = printWindowImage(m_parentHwnd, windowRect);
    if (image.isNull()) {
        qWarning() << "[browser] capture: PrintWindow returned no image";
        return false;
    }
    QString path = QFileInfo(file).isAbsolute()
        ? file
        : QDir(m_shotsDir.isEmpty() ? QCoreApplication::applicationDirPath() : m_shotsDir)
              .filePath(file);
    if (QFileInfo(path).suffix().isEmpty())
        path += QStringLiteral(".png");
    QDir().mkpath(QFileInfo(path).absolutePath());
    const bool saved = image.save(path);
    qInfo().noquote() << "[browser] capture ->" << QDir::toNativeSeparators(path)
                      << image.size() << (saved ? "OK" : "FAILED");
    return saved;
}

void WebViewHost::setStatus(const QString &status)
{
    if (m_status == status)
        return;
    m_status = status;
    qInfo().noquote() << "[browser]" << status;
    emit statsChanged();
}

void WebViewHost::setPageVisible(bool visible)
{
    if (m_pageVisible == visible)
        return;
    m_pageVisible = visible;
    emit statsChanged();
}

bool WebViewHost::eventFilter(QObject *watched, QEvent *event)
{
    if (event->type() == QEvent::Close && watched == m_rootWindow) {
        qInfo() << "[browser] main window closing: shutting WebView2 down first";
        shutdown();
    } else if (event->type() == QEvent::MouseButtonPress) {
        // Qt updates QML activeFocus but does not move Windows keyboard focus
        // back from a native child. Do it explicitly so typing returns to QML.
        HWND focus = GetFocus();
        if (m_parentHwnd && focus && focus != m_parentHwnd && IsChild(m_parentHwnd, focus)) {
            qInfo() << "[browser] QML press: returning OS focus to the Qt top-level";
            SetFocus(m_parentHwnd);
        }
    } else if (event->type() == QEvent::Hide || event->type() == QEvent::Show) {
        updateGeometry();
    }
    return QObject::eventFilter(watched, event);
}

void WebViewHost::shutdown()
{
    if (m_shuttingDown)
        return;
    m_shuttingDown = true;
    m_trackTimer.stop();

    if (m_controller) {
        m_controller->put_IsVisible(FALSE);
        m_controller->Close();
        qInfo() << "[browser] controller closed";
    }

    m_webview.Reset();
    m_controller3.Reset();
    m_controller.Reset();
    m_environment.Reset();
    m_regionHwnd = nullptr;
    m_parentHwnd = nullptr;

    if (m_window && m_window != m_rootWindow)
        m_window->removeEventFilter(this);
    if (m_rootWindow)
        m_rootWindow->removeEventFilter(this);
    m_window = nullptr;
    m_rootWindow = nullptr;
    m_dockItem = nullptr;
    m_attached = false;
    m_pageVisible = false;

    qInfo() << "[browser] shutdown complete (COM references released)";
}
