#include "webviewhost.h"

#include <QCoreApplication>
#include <QDir>
#include <QEvent>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonValue>
#include <QQuickItem>
#include <QQuickWindow>
#include <QScreen>
#include <QThread>
#include <QUrl>
#include <QVariant>
#include <QtMath>

#include <dwmapi.h>
#include <windows.h>

#include <algorithm>
#include <cmath>

namespace {

constexpr int kFlashIntervalMs = 60;
constexpr int kTrackIntervalMs = 16;

QString hrText(HRESULT hr)
{
    wchar_t *buffer = nullptr;
    const DWORD length = FormatMessageW(
        FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM
            | FORMAT_MESSAGE_IGNORE_INSERTS,
        nullptr, static_cast<DWORD>(hr), MAKELANGID(LANG_NEUTRAL, SUBLANG_DEFAULT),
        reinterpret_cast<LPWSTR>(&buffer), 0, nullptr);
    QString detail;
    if (length && buffer) {
        detail = QString::fromWCharArray(buffer, static_cast<int>(length)).trimmed();
    }
    if (buffer) {
        LocalFree(buffer);
    }
    return QStringLiteral("0x%1 %2")
        .arg(static_cast<quint32>(hr), 8, 16, QLatin1Char('0'))
        .arg(detail);
}

QString processImagePath(DWORD pid)
{
    HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if (!process) {
        return QStringLiteral("<open failed, GetLastError=%1>").arg(GetLastError());
    }
    wchar_t buffer[1024]{};
    DWORD size = DWORD(std::size(buffer));
    QString path;
    if (QueryFullProcessImageNameW(process, 0, buffer, &size)) {
        path = QString::fromWCharArray(buffer, int(size));
    }
    CloseHandle(process);
    return path;
}

double meanLuma(const QImage &image)
{
    if (image.isNull()) {
        return 0.0;
    }
    const int stepX = std::max(1, image.width() / 160);
    const int stepY = std::max(1, image.height() / 160);
    double sum = 0.0;
    int count = 0;
    for (int y = 0; y < image.height(); y += stepY) {
        const QRgb *line = reinterpret_cast<const QRgb *>(image.constScanLine(y));
        for (int x = 0; x < image.width(); x += stepX) {
            const QRgb p = line[x];
            sum += 0.2126 * qRed(p) + 0.7152 * qGreen(p) + 0.0722 * qBlue(p);
            ++count;
        }
    }
    return count ? sum / count : 0.0;
}

double whiteFraction(const QImage &image)
{
    if (image.isNull()) {
        return 0.0;
    }
    const int stepX = std::max(1, image.width() / 160);
    const int stepY = std::max(1, image.height() / 160);
    int white = 0;
    int count = 0;
    for (int y = 0; y < image.height(); y += stepY) {
        const QRgb *line = reinterpret_cast<const QRgb *>(image.constScanLine(y));
        for (int x = 0; x < image.width(); x += stepX) {
            const QRgb p = line[x];
            if (qRed(p) >= 240 && qGreen(p) >= 240 && qBlue(p) >= 240) {
                ++white;
            }
            ++count;
        }
    }
    return count ? double(white) / double(count) : 0.0;
}

void logWindowInfo(const QString &label, HWND hwnd)
{
    if (!hwnd || !IsWindow(hwnd)) {
        qInfo().noquote() << "[hwnd]" << label << "invalid";
        return;
    }
    RECT wr{};
    RECT cr{};
    GetWindowRect(hwnd, &wr);
    GetClientRect(hwnd, &cr);
    qInfo().noquote()
        << QStringLiteral("[hwnd] %1 %2 parent=%3 visible=%4 style=0x%5 ex=0x%6 "
                          "screen=(%7,%8 %9x%10) client=%11x%12")
               .arg(label)
               .arg(reinterpret_cast<quintptr>(hwnd))
               .arg(reinterpret_cast<quintptr>(GetParent(hwnd)))
               .arg(IsWindowVisible(hwnd) ? 1 : 0)
               .arg(quint32(GetWindowLongPtrW(hwnd, GWL_STYLE)), 8, 16, QLatin1Char('0'))
               .arg(quint32(GetWindowLongPtrW(hwnd, GWL_EXSTYLE)), 8, 16, QLatin1Char('0'))
               .arg(wr.left)
               .arg(wr.top)
               .arg(wr.right - wr.left)
               .arg(wr.bottom - wr.top)
               .arg(cr.right)
               .arg(cr.bottom);
}

} // namespace

WebViewHost::WebViewHost(QObject *parent)
    : QObject(parent)
{
    m_trackTimer.setInterval(kTrackIntervalMs);
    m_trackTimer.setTimerType(Qt::PreciseTimer);
    connect(&m_trackTimer, &QTimer::timeout, this, &WebViewHost::updateGeometry);

    m_flashTimer.setInterval(kFlashIntervalMs);
    connect(&m_flashTimer, &QTimer::timeout, this, &WebViewHost::onFlashTick);

    m_resizeTimer.setInterval(16);
    connect(&m_resizeTimer, &QTimer::timeout, this, &WebViewHost::onResizeTick);
}

WebViewHost::~WebViewHost()
{
    shutdown();
}

void WebViewHost::configure(const QString &phase, const QString &shotsDir,
                            bool darkBackground, int dwellMs, bool hideUntilReady)
{
    m_phase = phase;
    m_autoRun = phase == QStringLiteral("auto");
    m_shotsDir = QDir(shotsDir).absolutePath();
    m_darkBackground = darkBackground;
    m_hideUntilReady = hideUntilReady;
    m_dwellMs = dwellMs;

    QDir().mkpath(m_shotsDir);
    m_userDataDir = QDir(QCoreApplication::applicationDirPath())
                        .absoluteFilePath(QStringLiteral("webview2-profile"));
    QDir().mkpath(m_userDataDir);
    m_webDir = QDir(QCoreApplication::applicationDirPath())
                   .absoluteFilePath(QStringLiteral("web"));

    qInfo().noquote() << "[spike] phase=" << m_phase << "shots=" << m_shotsDir
                      << "bg=" << (m_darkBackground ? "dark" : "default-white")
                      << "hideUntilReady=" << m_hideUntilReady
                      << "userData=" << m_userDataDir << "web=" << m_webDir;
}

void WebViewHost::attach(QObject *windowObject, QQuickItem *dockItem, QQuickItem *qmlProbe)
{
    if (m_attached) {
        return;
    }
    auto *window = qobject_cast<QQuickWindow *>(windowObject);
    if (!window || !dockItem) {
        qWarning() << "[spike] attach() needs an ApplicationWindow and browserDock item";
        setStatus(QStringLiteral("attach failed: missing window or dock item"));
        return;
    }

    m_window = window;
    m_dockItem = dockItem;
    m_qmlProbe = qmlProbe;
    m_attached = true;

    m_parentHwnd = reinterpret_cast<HWND>(m_window->winId());
    if (!IsWindow(m_parentHwnd)) {
        qWarning() << "[spike] top-level HWND not valid yet";
        setStatus(QStringLiteral("top-level HWND not valid"));
        return;
    }

    const LONG_PTR style = GetWindowLongPtrW(m_parentHwnd, GWL_STYLE);
    if (!(style & WS_CLIPCHILDREN)) {
        SetWindowLongPtrW(m_parentHwnd, GWL_STYLE, style | WS_CLIPCHILDREN);
    }

    connect(m_dockItem, &QQuickItem::xChanged, this, &WebViewHost::updateGeometry);
    connect(m_dockItem, &QQuickItem::yChanged, this, &WebViewHost::updateGeometry);
    connect(m_dockItem, &QQuickItem::widthChanged, this, &WebViewHost::updateGeometry);
    connect(m_dockItem, &QQuickItem::heightChanged, this, &WebViewHost::updateGeometry);
    connect(m_dockItem, &QQuickItem::visibleChanged, this, &WebViewHost::updateGeometry);
    if (m_qmlProbe) {
        connect(m_qmlProbe, &QQuickItem::activeFocusChanged, this, [this] {
            if (m_qmlProbe && m_qmlProbe->hasActiveFocus() && m_parentHwnd
                && GetFocus() != m_parentHwnd) {
                qInfo() << "[focus] QML probe took activeFocus: SetFocus(Qt top-level)";
                SetFocus(m_parentHwnd);
            }
        });
    }
    connect(m_window, &QWindow::widthChanged, this, &WebViewHost::updateGeometry);
    connect(m_window, &QWindow::heightChanged, this, &WebViewHost::updateGeometry);
    connect(m_window, &QWindow::screenChanged, this,
            [this](QScreen *) { updateGeometry(); });
    connect(m_window, &QWindow::visibilityChanged, this,
            [this](QWindow::Visibility) { updateGeometry(); });
    connect(qApp, &QCoreApplication::aboutToQuit, this, &WebViewHost::shutdown);
    m_window->installEventFilter(this);

    m_startupClock.start();
    m_trackTimer.start();
    updateGeometry();

    qInfo().noquote() << "[spike] attached: parent HWND"
                      << reinterpret_cast<quintptr>(m_parentHwnd) << "title"
                      << m_window->title();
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
    qInfo().noquote() << "[webview2] Evergreen runtime:" << m_runtimeVersion;
    emit statsChanged();

    if (m_runtimeVersion.startsWith(QLatin1Char('<'))) {
        setStatus(QStringLiteral("WebView2 Runtime not found (Evergreen)"));
        qCritical().noquote() << "[webview2] No Evergreen runtime. Install the Microsoft Edge "
                                 "WebView2 Runtime.";
        return;
    }

    setStatus(QStringLiteral("creating environment..."));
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
        qCritical().noquote() << "[webview2] environment creation call failed:" << hrText(hr);
        setStatus(QStringLiteral("environment creation failed: %1").arg(hrText(hr)));
    }
}

void WebViewHost::onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *environment)
{
    m_msEnvironment = m_startupClock.elapsed();
    if (FAILED(result) || !environment) {
        qCritical().noquote() << "[webview2] environment failed after" << m_msEnvironment
                              << "ms:" << hrText(result);
        setStatus(QStringLiteral("environment failed: %1").arg(hrText(result)));
        return;
    }
    m_environment = environment;
    qInfo().noquote() << "[webview2] environment ready in" << m_msEnvironment << "ms"
                      << "(user data" << m_userDataDir << ")";
    setStatus(QStringLiteral("creating controller..."));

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
        qCritical().noquote() << "[webview2] CreateCoreWebView2Controller failed:"
                              << hrText(hr);
        setStatus(QStringLiteral("controller creation failed: %1").arg(hrText(hr)));
    }
}

void WebViewHost::onControllerCreated(HRESULT result, ICoreWebView2Controller *controller)
{
    m_msController = m_startupClock.elapsed();
    if (FAILED(result) || !controller) {
        qCritical().noquote() << "[webview2] controller failed after" << m_msController
                              << "ms:" << hrText(result);
        setStatus(QStringLiteral("controller failed: %1").arg(hrText(result)));
        return;
    }

    m_controller = controller;
    if (FAILED(m_controller->get_CoreWebView2(m_webview.GetAddressOf())) || !m_webview) {
        qCritical() << "[webview2] controller has no CoreWebView2";
        setStatus(QStringLiteral("controller has no CoreWebView2"));
        return;
    }

    qInfo().noquote() << "[webview2] controller ready in" << m_msController << "ms";

    Microsoft::WRL::ComPtr<ICoreWebView2Controller2> controller2;
    if (SUCCEEDED(m_controller.As(&controller2))) {
        COREWEBVIEW2_COLOR current{};
        if (SUCCEEDED(controller2->get_DefaultBackgroundColor(&current))) {
            qInfo().noquote()
                << QStringLiteral("[webview2] DefaultBackgroundColor before = A%1 R%2 G%3 B%4")
                       .arg(current.A)
                       .arg(current.R)
                       .arg(current.G)
                       .arg(current.B);
        }
        if (m_darkBackground) {
            const COREWEBVIEW2_COLOR dark{0xFF, 0x14, 0x15, 0x1A};
            const HRESULT bgHr = controller2->put_DefaultBackgroundColor(dark);
            qInfo().noquote() << "[webview2] DefaultBackgroundColor set to #14151a:"
                              << (SUCCEEDED(bgHr) ? "ok" : hrText(bgHr));
        }
    } else {
        qWarning() << "[webview2] ICoreWebView2Controller2 unavailable";
    }

    if (SUCCEEDED(m_controller.As(&m_controller3))) {
        m_controller3->put_ShouldDetectMonitorScaleChanges(FALSE);
        m_appliedDpr = m_window ? m_window->effectiveDevicePixelRatio() : 1.0;
        const HRESULT scaleHr = m_controller3->put_RasterizationScale(m_appliedDpr);
        qInfo().noquote() << "[webview2] RasterizationScale" << m_appliedDpr
                          << (SUCCEEDED(scaleHr) ? "ok" : hrText(scaleHr));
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
                COREWEBVIEW2_WEB_ERROR_STATUS errorStatus =
                    COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                if (args) {
                    args->get_IsSuccess(&success);
                    args->get_WebErrorStatus(&errorStatus);
                }
                if (!success) {
                    qWarning().noquote()
                        << "[webview2] navigation failed, error status" << int(errorStatus);
                }
                onNavigationCompleted(success != FALSE);
                return S_OK;
            })
            .Get(),
        &navigationToken);

    EventRegistrationToken focusToken{};
    m_controller->add_GotFocus(
        Microsoft::WRL::Callback<ICoreWebView2FocusChangedEventHandler>(
            [this](ICoreWebView2Controller *, IUnknown *) -> HRESULT {
                QQuickItem *active = m_window ? m_window->activeFocusItem() : nullptr;
                const bool hadQmlFocus =
                    active || (m_qmlProbe && m_qmlProbe->property("activeFocus").toBool());
                if (active) {
                    active->setFocus(false);
                }
                if (m_qmlProbe && m_qmlProbe->hasActiveFocus()) {
                    m_qmlProbe->setFocus(false);
                }
                if (hadQmlFocus) {
                    qInfo() << "[focus] WebView2 GotFocus: cleared stale QML activeFocus on"
                            << (active ? active->objectName() : QStringLiteral("<probe>"));
                }
                qInfo() << "[focus] native focus is now the WebView2 child; QML"
                        << (hadQmlFocus ? "focus was stale and has been cleared"
                                        : "had no active item");
                return S_OK;
            })
            .Get(),
        &focusToken);

    EventRegistrationToken processFailedToken{};
    m_webview->add_ProcessFailed(
        Microsoft::WRL::Callback<ICoreWebView2ProcessFailedEventHandler>(
            [](ICoreWebView2 *, ICoreWebView2ProcessFailedEventArgs *args) -> HRESULT {
                COREWEBVIEW2_PROCESS_FAILED_KIND kind = COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED;
                if (args) {
                    args->get_ProcessFailedKind(&kind);
                }
                qWarning() << "[webview2] process failed, kind" << int(kind);
                return S_OK;
            })
            .Get(),
        &processFailedToken);

    UINT32 browserPid = 0;
    if (SUCCEEDED(m_webview->get_BrowserProcessId(&browserPid))) {
        qInfo().noquote() << "[webview2] browser process pid" << browserPid << "exe"
                          << processImagePath(browserPid);
    }

    updateGeometry();
    locateWebViewHwnd();

    // Serve ./web through a virtual https host so the probe behaves like a
    // normal secure page (module workers, clipboard, etc. stay available).
    QString url;
    Microsoft::WRL::ComPtr<ICoreWebView2_3> webview3;
    const QString indexFile = QDir(m_webDir).absoluteFilePath(QStringLiteral("index.html"));
    if (SUCCEEDED(m_webview.As(&webview3))
        && SUCCEEDED(webview3->SetVirtualHostNameToFolderMapping(
            L"ferrous.spike", m_webDir.toStdWString().c_str(),
            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW))) {
        url = QStringLiteral("https://ferrous.spike/index.html");
    } else {
        url = QUrl::fromLocalFile(indexFile).toString();
        qWarning() << "[webview2] virtual host mapping unavailable, using" << url;
    }
    m_pageUrl = url;

    startFlashProbe();

    setStatus(QStringLiteral("navigating to %1").arg(url));
    const HRESULT navHr = m_webview->Navigate(url.toStdWString().c_str());
    if (FAILED(navHr)) {
        qCritical().noquote() << "[webview2] Navigate failed:" << hrText(navHr);
        setStatus(QStringLiteral("navigate failed: %1").arg(hrText(navHr)));
    }
}

void WebViewHost::onNavigationCompleted(bool success)
{
    m_msNavigation = m_startupClock.elapsed();
    m_webReady = success;
    emit webReadyChanged();

    setTimingText(QStringLiteral("environment %1 ms | controller %2 ms | navigation %3 ms")
                      .arg(m_msEnvironment)
                      .arg(m_msController)
                      .arg(m_msNavigation));
    qInfo().noquote() << "[webview2] navigation completed:"
                      << (success ? "success" : "failure") << "at" << m_msNavigation
                      << "ms since attach (env" << m_msEnvironment << "ms, controller"
                      << m_msController << "ms)";
    setStatus(success ? QStringLiteral("WebView2 page ready (%1)").arg(m_pageUrl)
                      : QStringLiteral("navigation failed"));

    locateWebViewHwnd();
    if (!success) {
        updateGeometry();
        return;
    }

    if (m_hideUntilReady) {
        qInfo() << "[webview2] hide-until-ready: revealing 180 ms after navigation completed";
        QTimer::singleShot(180, this, [this] {
            if (m_shuttingDown) {
                return;
            }
            m_revealReady = true;
            updateGeometry();
        });
    } else {
        updateGeometry();
    }

    QTimer::singleShot(600, this, [this] { stopFlashProbe(); });

    if (m_autoRun && !m_autoStarted) {
        m_autoStarted = true;
        waitThen(700, [this] { beginAutomation(); });
    }
}

bool WebViewHost::isWindowVisible() const
{
    if (!m_window) {
        return false;
    }
    const QWindow::Visibility visibility = m_window->visibility();
    return m_window->isVisible() && visibility != QWindow::Minimized
        && visibility != QWindow::Hidden;
}

void WebViewHost::updateGeometry()
{
    if (m_shuttingDown || !m_window || !m_dockItem || !m_parentHwnd) {
        return;
    }
    if (!IsWindow(m_parentHwnd)) {
        return;
    }

    if (!isWindowVisible() || !m_dockItem->isVisible() || m_dockItem->width() < 0.5
        || m_dockItem->height() < 0.5) {
        if (m_controller) {
            m_controller->put_IsVisible(FALSE);
        }
        return;
    }

    const QRectF sceneRect = m_dockItem->mapRectToScene(
        QRectF(0.0, 0.0, m_dockItem->width(), m_dockItem->height()));
    const qreal dpr = m_window->effectiveDevicePixelRatio();
    const QRect pixelRect(qRound(sceneRect.x() * dpr), qRound(sceneRect.y() * dpr),
                          qRound(sceneRect.width() * dpr),
                          qRound(sceneRect.height() * dpr));

    if (pixelRect.width() < 2 || pixelRect.height() < 2) {
        if (m_controller) {
            m_controller->put_IsVisible(FALSE);
        }
        return;
    }

    qreal radius = m_dockItem->property("cornerRadius").toReal();
    if (!(radius > 0.0)) {
        radius = 12.0;
    }
    const int radiusPx = qMax(2, qRound(radius * dpr));

    const bool targetChanged = pixelRect != m_dockPixelRect || radiusPx != m_radiusPx;
    m_dockPixelRect = pixelRect;
    m_radiusPx = radiusPx;

    if (m_controller) {
        if (m_controller3 && !qFuzzyCompare(dpr, m_appliedDpr)) {
            m_controller3->put_RasterizationScale(dpr);
            m_appliedDpr = dpr;
        }
        const bool mustApply =
            pixelRect != m_appliedPixelRect || radiusPx != m_appliedRadiusPx;
        if (mustApply) {
            const RECT bounds{pixelRect.x(), pixelRect.y(), pixelRect.right() + 1,
                              pixelRect.bottom() + 1};
            const HRESULT hr = m_controller->put_Bounds(bounds);
            if (FAILED(hr)) {
                qWarning().noquote() << "[webview2] put_Bounds failed:" << hrText(hr);
            }
            applyRoundedRegion(pixelRect.width(), pixelRect.height(), radiusPx);
            if (m_regionHwnd) {
                SetWindowPos(m_regionHwnd, HWND_TOP, 0, 0, 0, 0,
                             SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            m_appliedPixelRect = pixelRect;
            m_appliedRadiusPx = radiusPx;
            logWindowInfo(QStringLiteral("region host"), m_regionHwnd);
            logWindowInfo(QStringLiteral("qt top-level"), m_parentHwnd);
            qInfo().noquote()
                << QStringLiteral("[geometry] dock %1x%2 @ (%3,%4) logical | DPR %5 | "
                                  "webview %6x%7 px @ (%8,%9) | radius %10 px | hwnd %11")
                       .arg(sceneRect.width(), 0, 'f', 1)
                       .arg(sceneRect.height(), 0, 'f', 1)
                       .arg(sceneRect.x(), 0, 'f', 1)
                       .arg(sceneRect.y(), 0, 'f', 1)
                       .arg(dpr, 0, 'f', 3)
                       .arg(pixelRect.width())
                       .arg(pixelRect.height())
                       .arg(pixelRect.x())
                       .arg(pixelRect.y())
                       .arg(radiusPx)
                       .arg(reinterpret_cast<quintptr>(m_regionHwnd));
        }
        m_controller->put_IsVisible((!m_hideUntilReady || m_revealReady) ? TRUE : FALSE);
    }

    const QString mapping =
        QStringLiteral("dock %1x%2@(%3,%4) DPR %5 | webview %6x%7 px @ (%8,%9) r%10 | hwnd %11")
            .arg(sceneRect.width(), 0, 'f', 0)
            .arg(sceneRect.height(), 0, 'f', 0)
            .arg(sceneRect.x(), 0, 'f', 0)
            .arg(sceneRect.y(), 0, 'f', 0)
            .arg(dpr, 0, 'f', 2)
            .arg(pixelRect.width())
            .arg(pixelRect.height())
            .arg(pixelRect.x())
            .arg(pixelRect.y())
            .arg(radiusPx)
            .arg(reinterpret_cast<quintptr>(m_regionHwnd));
    if (mapping != m_mappingText) {
        m_mappingText = mapping;
        emit statsChanged();
    }
}

void WebViewHost::applyRoundedRegion(int width, int height, int radiusPx)
{
    if (!m_regionHwnd || !IsWindow(m_regionHwnd)) {
        locateWebViewHwnd();
    }
    if (!m_regionHwnd || !IsWindow(m_regionHwnd)) {
        return;
    }
    HRGN region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radiusPx * 2, radiusPx * 2);
    if (region) {
        if (!SetWindowRgn(m_regionHwnd, region, TRUE)) {
            qWarning() << "[webview2] SetWindowRgn failed" << GetLastError();
            DeleteObject(region);
        }
    }
}

void WebViewHost::locateWebViewHwnd()
{
    m_regionHwnd = nullptr;
    if (!m_parentHwnd || !IsWindow(m_parentHwnd)) {
        return;
    }
    EnumChildWindows(
        m_parentHwnd,
        [](HWND hwnd, LPARAM lp) -> BOOL {
            auto *self = reinterpret_cast<WebViewHost *>(lp);
            wchar_t className[256]{};
            wchar_t title[256]{};
            GetClassNameW(hwnd, className, int(std::size(className)));
            GetWindowTextW(hwnd, title, int(std::size(title)));
            DWORD pid = 0;
            GetWindowThreadProcessId(hwnd, &pid);
            qInfo().noquote() << "[webview2] child hwnd"
                              << reinterpret_cast<quintptr>(hwnd) << "class"
                              << QString::fromWCharArray(className) << "title"
                              << QString::fromWCharArray(title) << "pid" << pid;
            logWindowInfo(QStringLiteral("child"), hwnd);
            if (!self->m_regionHwnd && wcsstr(className, L"Chrome_WidgetWin")) {
                self->m_regionHwnd = hwnd;
            }
            return TRUE;
        },
        reinterpret_cast<LPARAM>(this));
    qInfo().noquote() << "[webview2] clipping HWND"
                      << reinterpret_cast<quintptr>(m_regionHwnd);
}

QImage WebViewHost::captureScreenRect(const QRect &rect) const
{
    if (rect.width() <= 0 || rect.height() <= 0) {
        return {};
    }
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
        const BOOL ok = BitBlt(memoryDc, 0, 0, rect.width(), rect.height(), screenDc,
                               rect.x(), rect.y(), SRCCOPY | CAPTUREBLT);
        GdiFlush();
        if (ok) {
            image = QImage(static_cast<const uchar *>(bits), rect.width(), rect.height(),
                           rect.width() * 4, QImage::Format_RGB32)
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

QImage WebViewHost::capturePrintWindow(const QRect &rect) const
{
    if (!m_parentHwnd || rect.width() <= 0 || rect.height() <= 0) {
        return {};
    }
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
        const BOOL ok = PrintWindow(m_parentHwnd, memoryDc, 2 /* PW_RENDERFULLCONTENT */);
        GdiFlush();
        if (ok) {
            image = QImage(static_cast<const uchar *>(bits), rect.width(), rect.height(),
                           rect.width() * 4, QImage::Format_RGB32)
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

QRect WebViewHost::childScreenRect() const
{
    if (!m_parentHwnd || m_dockPixelRect.isEmpty()) {
        return {};
    }
    POINT origin{0, 0};
    ClientToScreen(m_parentHwnd, &origin);
    return QRect(origin.x + m_dockPixelRect.x(), origin.y + m_dockPixelRect.y(),
                 m_dockPixelRect.width(), m_dockPixelRect.height());
}

bool WebViewHost::capture(const QString &name)
{
    if (!m_parentHwnd || !IsWindow(m_parentHwnd)) {
        qWarning() << "[capture] no parent HWND";
        return false;
    }
    QDir().mkpath(m_shotsDir);
    DwmFlush();

    RECT wr{};
    GetWindowRect(m_parentHwnd, &wr);
    const QRect windowRect(wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top);

    RECT cr{};
    GetClientRect(m_parentHwnd, &cr);
    POINT clientOrigin{0, 0};
    ClientToScreen(m_parentHwnd, &clientOrigin);
    const QRect clientRect(clientOrigin.x, clientOrigin.y, cr.right, cr.bottom);
    const QRect clientCrop(clientOrigin.x - windowRect.x(), clientOrigin.y - windowRect.y(),
                           cr.right, cr.bottom);

    const QImage screen = captureScreenRect(clientRect);
    QImage printWindow = capturePrintWindow(windowRect);
    if (!printWindow.isNull() && clientCrop.isValid()) {
        printWindow = printWindow.copy(clientCrop);
    }

    bool saved = false;
    const QImage &primary = printWindow.isNull() ? screen : printWindow;
    if (!primary.isNull()) {
        const QString path = QDir(m_shotsDir).filePath(name + QStringLiteral(".png"));
        saved = primary.save(path) || saved;
        qInfo().noquote() << "[capture] primary ->" << path << primary.size()
                          << "luma" << QString::number(meanLuma(primary), 'f', 1);
    }
    if (!printWindow.isNull()) {
        const QString path =
            QDir(m_shotsDir).filePath(name + QStringLiteral("_printwindow.png"));
        saved = printWindow.save(path) || saved;
    }
    if (!screen.isNull()) {
        const QString path =
            QDir(m_shotsDir).filePath(name + QStringLiteral("_screen.png"));
        saved = screen.save(path) || saved;
    }
    const QRect childRect = childScreenRect();
    if (!childRect.isEmpty()) {
        const QImage child = captureScreenRect(childRect);
        if (!child.isNull()) {
            const QString path =
                QDir(m_shotsDir).filePath(name + QStringLiteral("_webview.png"));
            saved = child.save(path) || saved;
            qInfo().noquote() << "[capture] webview crop ->" << path << child.size();
        }
    }
    return saved;
}

void WebViewHost::captureNow(const QString &name)
{
    capture(name);
}

QPoint WebViewHost::screenPointForScene(const QPointF &scenePoint) const
{
    POINT origin{0, 0};
    if (m_parentHwnd) {
        ClientToScreen(m_parentHwnd, &origin);
    }
    const qreal dpr = m_window ? m_window->effectiveDevicePixelRatio() : 1.0;
    return QPoint(origin.x + qRound(scenePoint.x() * dpr),
                  origin.y + qRound(scenePoint.y() * dpr));
}

QPoint WebViewHost::screenPointForItem(QQuickItem *item) const
{
    if (!item || !m_window) {
        return {};
    }
    const QRectF scene = item->mapRectToScene(
        QRectF(0.0, 0.0, item->width(), item->height()));
    return screenPointForScene(scene.center());
}

QPoint WebViewHost::webViewCenterScreen() const
{
    POINT origin{0, 0};
    if (m_parentHwnd) {
        ClientToScreen(m_parentHwnd, &origin);
    }
    return QPoint(origin.x + m_dockPixelRect.center().x(),
                  origin.y + m_dockPixelRect.center().y());
}

void WebViewHost::requestStats(const std::function<void(const QJsonObject &)> &callback)
{
    if (m_shuttingDown || !m_webview) {
        callback({});
        return;
    }
    using Handler = ICoreWebView2ExecuteScriptCompletedHandler;
    const HRESULT hr = m_webview->ExecuteScript(
        L"window.spikeStats ? window.spikeStats() : null",
        Microsoft::WRL::Callback<Handler>(
            [callback](HRESULT result, LPCWSTR json) -> HRESULT {
                if (FAILED(result) || !json) {
                    callback({});
                    return S_OK;
                }
                const QString text = QString::fromWCharArray(json);
                const QJsonDocument doc = QJsonDocument::fromJson(text.toUtf8());
                callback(doc.object());
                return S_OK;
            })
            .Get());
    if (FAILED(hr)) {
        callback({});
    }
}

void WebViewHost::activateWindow()
{
    if (!m_parentHwnd) {
        return;
    }
    ShowWindow(m_parentHwnd, SW_RESTORE);

    // The test harness may be running under another foreground window. Attach
    // to the foreground thread briefly so SetForegroundWindow is allowed.
    const HWND foreground = GetForegroundWindow();
    const DWORD foregroundThread =
        foreground ? GetWindowThreadProcessId(foreground, nullptr) : 0;
    const DWORD thisThread = GetCurrentThreadId();
    const bool attached = foregroundThread && foregroundThread != thisThread
        && AttachThreadInput(thisThread, foregroundThread, TRUE);

    BringWindowToTop(m_parentHwnd);
    SetForegroundWindow(m_parentHwnd);
    SetActiveWindow(m_parentHwnd);

    if (attached) {
        AttachThreadInput(thisThread, foregroundThread, FALSE);
    }

    qInfo().noquote() << "[input] foreground hwnd"
                      << reinterpret_cast<quintptr>(GetForegroundWindow()) << "(target"
                      << reinterpret_cast<quintptr>(m_parentHwnd) << ") focus"
                      << reinterpret_cast<quintptr>(GetFocus()) << "attached"
                      << attached;
}

void WebViewHost::clickAt(const QPoint &screenPoint)
{
    SetCursorPos(screenPoint.x(), screenPoint.y());
    QThread::msleep(60);
    INPUT inputs[2]{};
    inputs[0].type = INPUT_MOUSE;
    inputs[0].mi.dwFlags = MOUSEEVENTF_LEFTDOWN;
    inputs[1].type = INPUT_MOUSE;
    inputs[1].mi.dwFlags = MOUSEEVENTF_LEFTUP;
    const UINT sent = SendInput(2, inputs, sizeof(INPUT));
    qInfo().noquote() << "[input] click at" << screenPoint << "SendInput" << sent << "/2"
                      << "focus class"
                      << [&] {
                             wchar_t cls[128]{};
                             if (HWND focus = GetFocus()) {
                                 GetClassNameW(focus, cls, int(std::size(cls)));
                             }
                             return QString::fromWCharArray(cls);
                         }();
    QThread::msleep(40);
}

void WebViewHost::wheelAt(const QPoint &screenPoint, int notches)
{
    SetCursorPos(screenPoint.x(), screenPoint.y());
    QThread::msleep(60);
    INPUT input{};
    input.type = INPUT_MOUSE;
    input.mi.dwFlags = MOUSEEVENTF_WHEEL;
    input.mi.mouseData = static_cast<DWORD>(-120 * notches);
    const UINT sent = SendInput(1, &input, sizeof(INPUT));
    qInfo().noquote() << "[input] wheel" << notches << "notches at" << screenPoint
                      << "SendInput" << sent;
}

void WebViewHost::typeText(const QString &text)
{
    QVector<INPUT> inputs;
    inputs.reserve(text.size() * 2);
    for (const QChar ch : text) {
        INPUT down{};
        down.type = INPUT_KEYBOARD;
        down.ki.wVk = 0;
        down.ki.wScan = ch.unicode();
        down.ki.dwFlags = KEYEVENTF_UNICODE;
        inputs.append(down);
        INPUT up = down;
        up.ki.dwFlags = KEYEVENTF_UNICODE | KEYEVENTF_KEYUP;
        inputs.append(up);
    }
    const UINT sent = SendInput(static_cast<UINT>(inputs.size()), inputs.data(),
                                sizeof(INPUT));
    qInfo().noquote() << "[input] typed" << text << "SendInput" << sent << "/"
                      << inputs.size();
}

void WebViewHost::waitThen(int ms, const std::function<void()> &fn)
{
    QTimer::singleShot(ms, this, [fn] { fn(); });
}

void WebViewHost::startFlashProbe()
{
    if (!m_autoRun || m_flashProbeActive) {
        return;
    }
    m_flashProbeActive = true;
    m_flashFrames = 0;
    m_flashMaxWhite = 0.0;
    m_flashMaxLuma = 0.0;
    m_flashFirstLuma = 0.0;
    m_flashFirst = {};
    m_flashPeak = {};
    m_flashClock.start();
    m_flashTimer.start();
    qInfo() << "[flash] probe started before first navigation";
    QTimer::singleShot(4000, this, [this] { stopFlashProbe(); });
}

void WebViewHost::stopFlashProbe()
{
    if (!m_flashProbeActive) {
        return;
    }
    m_flashProbeActive = false;
    m_flashTimer.stop();

    const QString dir = QDir(m_shotsDir).filePath(QStringLiteral("flash"));
    QDir().mkpath(dir);
    if (!m_flashFirst.isNull()) {
        m_flashFirst.save(QDir(dir).filePath(QStringLiteral("first-frame.png")));
    }
    if (!m_flashPeak.isNull()) {
        m_flashPeak.save(QDir(dir).filePath(QStringLiteral("peak-white.png")));
    }
    qInfo().noquote()
        << QStringLiteral("[flash] summary: frames=%1 firstLuma=%2 maxLuma=%3 "
                          "maxWhiteFraction=%4 duration=%5ms")
               .arg(m_flashFrames)
               .arg(m_flashFirstLuma, 0, 'f', 1)
               .arg(m_flashMaxLuma, 0, 'f', 1)
               .arg(m_flashMaxWhite, 0, 'f', 3)
               .arg(m_flashClock.elapsed());
}

void WebViewHost::onFlashTick()
{
    if (!m_flashProbeActive) {
        return;
    }
    const QRect rect = childScreenRect();
    if (rect.isEmpty()) {
        return;
    }
    const QImage frame = captureScreenRect(rect);
    if (frame.isNull()) {
        return;
    }
    const double luma = meanLuma(frame);
    const double white = whiteFraction(frame);
    if (m_flashFrames == 0) {
        m_flashFirst = frame;
        m_flashFirstLuma = luma;
    }
    ++m_flashFrames;
    if (white > m_flashMaxWhite) {
        m_flashMaxWhite = white;
        m_flashPeak = frame;
    }
    m_flashMaxLuma = std::max(m_flashMaxLuma, luma);
    if (m_flashFrames <= 3 || m_flashFrames % 10 == 0) {
        qInfo().noquote() << QStringLiteral("[flash] t=%1ms luma=%2 white=%3")
                                 .arg(m_flashClock.elapsed())
                                 .arg(luma, 0, 'f', 1)
                                 .arg(white, 0, 'f', 3);
    }
}

void WebViewHost::beginAutomation()
{
    qInfo() << "[auto] begin";
    autoStepPage();
}

void WebViewHost::autoStepPage()
{
    capture(QStringLiteral("01-dock-page"));
    requestStats([this](const QJsonObject &stats) {
        appendInputLog(QStringLiteral("page: dpr=%1 title=%2 ua=%3")
                           .arg(stats.value(QStringLiteral("dpr")).toDouble())
                           .arg(stats.value(QStringLiteral("title")).toString())
                           .arg(stats.value(QStringLiteral("ua")).toString().left(60)));
        waitThen(350, [this] { autoStepPopup(); });
    });
}

void WebViewHost::autoStepPopup()
{
    QMetaObject::invokeMethod(m_window, "showSpikePopup");
    waitThen(450, [this] {
        capture(QStringLiteral("02-overlap-popup"));
        appendInputLog(QStringLiteral(
            "popup over dock: QML popup is clipped wherever the native WebView2 HWND "
            "overlaps (airspace)"));
        QMetaObject::invokeMethod(m_window, "hideSpikePopup");
        waitThen(350, [this] { autoStepInput(); });
    });
}

void WebViewHost::autoStepInput()
{
    activateWindow();
    waitThen(250, [this] {
        clickAt(webViewCenterScreen());
        waitThen(350, [this] {
            wheelAt(webViewCenterScreen(), 2);
            waitThen(300, [this] {
                typeText(QStringLiteral("ferrous"));
                waitThen(550, [this] { autoAfterWebInput(); });
            });
        });
    });
}

void WebViewHost::autoAfterWebInput()
{
    requestStats([this](const QJsonObject &stats) {
        m_statsAfterWeb = stats;
        appendInputLog(QStringLiteral("web input: clicks=%1 wheels=%2 keys=%3 typed=%4")
                           .arg(stats.value(QStringLiteral("clicks")).toInt())
                           .arg(stats.value(QStringLiteral("wheels")).toInt())
                           .arg(stats.value(QStringLiteral("keys")).toInt())
                           .arg(stats.value(QStringLiteral("text")).toString()));
        capture(QStringLiteral("03-web-input"));

        // Click the QML text field on the left; focus must leave the web page.
        clickAt(screenPointForItem(m_qmlProbe));
        waitThen(450, [this] {
            typeText(QStringLiteral("qml1"));
            waitThen(500, [this] { autoAfterQmlInput(); });
        });
    });
}

void WebViewHost::autoAfterQmlInput()
{
    m_qmlTextAfterTyping = m_qmlProbe ? m_qmlProbe->property("text").toString() : QString();
    requestStats([this](const QJsonObject &stats) {
        m_statsAfterQml = stats;
        appendInputLog(QStringLiteral("QML field text=\"%1\" activeFocus=%2; web keys %3 -> %4")
                           .arg(m_qmlTextAfterTyping)
                           .arg(m_qmlProbe && m_qmlProbe->property("activeFocus").toBool())
                           .arg(m_statsAfterWeb.value(QStringLiteral("keys")).toInt())
                           .arg(stats.value(QStringLiteral("keys")).toInt()));

        clickAt(webViewCenterScreen());
        waitThen(400, [this] {
            m_qmlFocusAfterWeb =
                m_qmlProbe && m_qmlProbe->property("activeFocus").toBool();
            typeText(QStringLiteral("web2"));
            waitThen(550, [this] { autoAfterSecondWebInput(); });
        });
    });
}

void WebViewHost::autoAfterSecondWebInput()
{
    requestStats([this](const QJsonObject &stats) {
        m_statsAfterWeb2 = stats;
        const int webKeys = m_statsAfterWeb.value(QStringLiteral("keys")).toInt();
        const int qmlKeys = m_statsAfterQml.value(QStringLiteral("keys")).toInt();
        const int finalKeys = stats.value(QStringLiteral("keys")).toInt();
        const QString qmlText =
            m_qmlProbe ? m_qmlProbe->property("text").toString() : QString();

        const bool clickPass = m_statsAfterWeb.value(QStringLiteral("clicks")).toInt() >= 1;
        const bool wheelPass = m_statsAfterWeb.value(QStringLiteral("wheels")).toInt() >= 1;
        const bool qmlTypingPass = m_qmlTextAfterTyping == QStringLiteral("qml1");
        const bool noLeak = qmlKeys == webKeys;
        const bool webTypingPass = finalKeys >= qmlKeys + 4;
        const bool qmlRetained = qmlText == QStringLiteral("qml1");

        appendInputLog(QStringLiteral(
                           "RESULT click=%1 wheel=%2 qmlTyping=%3 qmlNoLeak=%4 "
                           "webTypingAfterRefocus=%5 qmlTextRetained=%6")
                           .arg(clickPass ? "PASS" : "FAIL")
                           .arg(wheelPass ? "PASS" : "FAIL")
                           .arg(qmlTypingPass ? "PASS" : "FAIL")
                           .arg(noLeak ? "PASS" : "FAIL")
                           .arg(webTypingPass ? "PASS" : "FAIL")
                           .arg(qmlRetained ? "PASS" : "FAIL"));
        appendInputLog(QStringLiteral(
                           "focus quirk: QML activeFocus after clicking web = %1 "
                           "(native child focus is not reflected by Qt; GotFocus clears it)")
                           .arg(m_qmlFocusAfterWeb ? "true" : "false"));
        appendInputLog(QStringLiteral("final web: clicks=%1 wheels=%2 keys=%3 typed=%4 dpr=%5")
                           .arg(stats.value(QStringLiteral("clicks")).toInt())
                           .arg(stats.value(QStringLiteral("wheels")).toInt())
                           .arg(finalKeys)
                           .arg(stats.value(QStringLiteral("text")).toString())
                           .arg(stats.value(QStringLiteral("dpr")).toDouble()));
        capture(QStringLiteral("04-input-handoff"));
        waitThen(350, [this] { autoResizeStart(); });
    });
}

void WebViewHost::autoResizeStart()
{
    appendInputLog(QStringLiteral("resize animation: 1440x820 -> 1720x920 -> back"));
    m_resizeStep = 0;
    m_resizeTimer.start();
}

void WebViewHost::onResizeTick()
{
    if (!m_window) {
        m_resizeTimer.stop();
        return;
    }
    ++m_resizeStep;
    const int amplitude = m_resizeStep <= 20 ? m_resizeStep : 40 - m_resizeStep;
    m_window->resize(1440 + amplitude * 14, 820 + amplitude * 5);

    if (m_resizeStep == 20) {
        capture(QStringLiteral("05-resize-mid"));
        qInfo() << "[resize] mid" << m_dockPixelRect;
    } else if (m_resizeStep == 24) {
        capture(QStringLiteral("05b-resize-mid"));
    }

    if (m_resizeStep >= 40) {
        m_resizeTimer.stop();
        qInfo() << "[resize] restored" << m_dockPixelRect;
        waitThen(400, [this] {
            pulseDockWidthViaQml();
            waitThen(300, [this] {
                capture(QStringLiteral("06-splitter"));
                qInfo() << "[resize] during splitter pulse" << m_dockPixelRect;
                waitThen(500, [this] { autoFinish(); });
            });
        });
    }
}

void WebViewHost::pulseDockWidthViaQml()
{
    const bool ok = QMetaObject::invokeMethod(m_window, "pulseDockWidth");
    qInfo() << "[resize] pulseDockWidth invoked:" << ok;
}

void WebViewHost::autoFinish()
{
    capture(QStringLiteral("07-final"));
    appendInputLog(QStringLiteral("automation complete; closing WebView2 controller"));
    qInfo() << "[auto] complete; requesting shutdown";
    m_shutdownClock.start();
    QTimer::singleShot(250, qApp, [] { QCoreApplication::quit(); });
}

void WebViewHost::reload()
{
    if (m_webview) {
        m_webview->Reload();
        qInfo() << "[webview2] reload requested";
    }
}

void WebViewHost::focusWeb()
{
    if (m_controller) {
        m_controller->MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        qInfo() << "[focus] MoveFocus(programmatic) sent to WebView2";
    }
}

void WebViewHost::focusQmlProbe()
{
    if (m_qmlProbe) {
        m_qmlProbe->forceActiveFocus();
        qInfo() << "[focus] QML probe forceActiveFocus";
    }
}

void WebViewHost::setStatus(const QString &status)
{
    if (m_status == status) {
        return;
    }
    m_status = status;
    qInfo().noquote() << "[status]" << status;
    emit statsChanged();
}

void WebViewHost::appendInputLog(const QString &line)
{
    qInfo().noquote() << "[evidence]" << line;
    m_inputLog.append(line);
    while (m_inputLog.size() > 10) {
        m_inputLog.removeFirst();
    }
    emit statsChanged();
}

void WebViewHost::setTimingText(const QString &text)
{
    m_timingText = text;
    emit statsChanged();
}

bool WebViewHost::eventFilter(QObject *watched, QEvent *event)
{
    if (watched == m_window && event->type() == QEvent::Close) {
        qInfo() << "[shutdown] window Close event: closing WebView2 before the parent dies";
        shutdown();
    } else if (watched == m_window && event->type() == QEvent::MouseButtonPress) {
        // A click on any QML content must take Windows keyboard focus back from
        // the WebView2 child. Qt updates activeFocus but does not call SetFocus
        // on the top-level while a native child owns it.
        if (m_parentHwnd && GetFocus() != m_parentHwnd) {
            qInfo().noquote() << "[focus] QML mouse press: returning OS focus from"
                              << reinterpret_cast<quintptr>(GetFocus()) << "to Qt window";
            SetFocus(m_parentHwnd);
        }
    }
    return QObject::eventFilter(watched, event);
}

void WebViewHost::shutdown()
{
    if (m_shuttingDown) {
        return;
    }
    m_shuttingDown = true;

    m_trackTimer.stop();
    m_flashTimer.stop();
    m_resizeTimer.stop();

    if (m_controller) {
        m_controller->put_IsVisible(FALSE);
        m_controller->Close();
        qInfo() << "[shutdown] ICoreWebView2Controller::Close() called";
    }

    m_webview.Reset();
    m_controller3.Reset();
    m_controller.Reset();
    m_environment.Reset();
    m_regionHwnd = nullptr;

    if (m_window) {
        m_window->removeEventFilter(this);
    }
    m_window = nullptr;
    m_dockItem = nullptr;

    qInfo().noquote() << "[shutdown] complete after"
                      << (m_shutdownClock.isValid() ? m_shutdownClock.elapsed() : -1)
                      << "ms (COM references released)";
}
