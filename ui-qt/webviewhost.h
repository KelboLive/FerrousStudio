#pragma once

#include <QObject>
#include <QPointer>
#include <QRect>
#include <QString>
#include <QTimer>

#include <windows.h>
#include <wrl.h>
#include <WebView2.h>

class QQuickItem;
class QQuickWindow;

// Hosts a windowed Microsoft WebView2 controller as a native child of a Qt
// Quick window. The QML item passed to attach() defines the target rectangle;
// the native HWND tracks it in physical pixels, is clipped to the same rounded
// region as the QML frame, and is hidden until the page has painted.
//
// Ported from qt-webview-spike/webviewhost.* with the evidence/automation code
// removed. Production will move this to wry (see ui-qt/README.md and
// docs/QT-DECISIONS.md); this C++ host is the Qt-shell integration slice.
//
// Lifetime: attach() only stores the window/item and starts a geometry timer.
// WebView2 is created lazily by ensureStarted(), normally when the Browser dock
// first becomes visible. shutdown() closes the controller, releases every COM
// reference and detaches from the Qt window before the parent HWND is destroyed.
//
// Native airspace rule: the child HWND composites above all in-scene QML. The
// shell sets `covered` while an in-scene overlay (toast, evidence card, item
// popup) overlaps the dock, which hides the controller. Native popup windows
// (QML Menu/Dialog on the default Popup.Window path, KDDW floating windows) are
// separate HWNDs and may overlap the page normally.
class WebViewHost : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString url READ url NOTIFY urlChanged)
    Q_PROPERTY(QString status READ status NOTIFY statsChanged)
    Q_PROPERTY(QString runtimeVersion READ runtimeVersion NOTIFY statsChanged)
    Q_PROPERTY(QString mappingText READ mappingText NOTIFY statsChanged)
    Q_PROPERTY(bool ready READ ready NOTIFY statsChanged)
    Q_PROPERTY(bool pageVisible READ pageVisible NOTIFY statsChanged)
    Q_PROPERTY(bool covered READ covered WRITE setCovered NOTIFY coveredChanged)
    Q_PROPERTY(bool floating READ floating NOTIFY statsChanged)
    Q_PROPERTY(bool floatingBlocked READ floatingBlocked NOTIFY statsChanged)
    Q_PROPERTY(bool canGoBack READ canGoBack NOTIFY statsChanged)
    Q_PROPERTY(bool canGoForward READ canGoForward NOTIFY statsChanged)

public:
    explicit WebViewHost(QObject *parent = nullptr);
    ~WebViewHost() override;

    QString url() const { return m_url; }
    QString status() const { return m_status; }
    QString runtimeVersion() const { return m_runtimeVersion; }
    QString mappingText() const { return m_mappingText; }
    bool ready() const { return m_ready; }
    bool pageVisible() const { return m_pageVisible; }
    bool covered() const { return m_covered; }
    bool floating() const;
    bool floatingBlocked() const { return m_floatingBlocked; }
    bool canGoBack() const { return m_canGoBack; }
    bool canGoForward() const { return m_canGoForward; }

    void setCovered(bool covered);
    void setUserDataDir(const QString &dir);
    void setShotsDir(const QString &dir) { m_shotsDir = dir; }

    // windowObject is the ApplicationWindow that owns the dock; dockItem is the
    // QML placeholder (its "cornerRadius" property is honoured when present).
    Q_INVOKABLE void attach(QObject *windowObject, QQuickItem *dockItem);
    Q_INVOKABLE void ensureStarted();
    Q_INVOKABLE void navigate(const QString &text);
    Q_INVOKABLE void reload();
    Q_INVOKABLE void goBack();
    Q_INVOKABLE void goForward();
    Q_INVOKABLE void focusWeb();
    Q_INVOKABLE bool capture(const QString &file);

    void shutdown();

signals:
    void urlChanged();
    void statsChanged();
    void coveredChanged();

protected:
    bool eventFilter(QObject *watched, QEvent *event) override;

private:
    template <typename T>
    using ComPtr = Microsoft::WRL::ComPtr<T>;

    void bindWindow(QQuickWindow *window);
    void onDockWindowChanged();
    void createEnvironment();
    void onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *environment);
    void onControllerCreated(HRESULT result, ICoreWebView2Controller *controller);
    void onNavigationCompleted(bool success);
    void onSourceChanged(const QString &source);
    void updateHistoryState();
    void updateGeometry();
    void locateWebViewHwnd();
    void applyRoundedRegion(int width, int height, int radiusPx);
    void returnFocusToQt();
    void setStatus(const QString &status);
    void setPageVisible(bool visible);
    bool shouldBeVisible() const;
    void addClipChildren(HWND hwnd);

    QPointer<QQuickWindow> m_rootWindow;
    QPointer<QQuickWindow> m_window;
    QPointer<QQuickItem> m_dockItem;

    HWND m_parentHwnd = nullptr;
    HWND m_regionHwnd = nullptr;

    ComPtr<ICoreWebView2Environment> m_environment;
    ComPtr<ICoreWebView2Controller> m_controller;
    ComPtr<ICoreWebView2Controller3> m_controller3;
    ComPtr<ICoreWebView2> m_webview;

    QTimer m_trackTimer;

    QString m_userDataDir;
    QString m_webDir;
    QString m_shotsDir;
    QString m_url;
    QString m_pendingUrl;
    QString m_status = QStringLiteral("browser not attached");
    QString m_runtimeVersion = QStringLiteral("unknown");
    QString m_mappingText;

    bool m_attached = false;
    bool m_started = false;
    bool m_shuttingDown = false;
    bool m_ready = false;
    bool m_revealReady = false;
    bool m_pageVisible = false;
    bool m_covered = false;
    bool m_floatingBlocked = false;
    bool m_canGoBack = false;
    bool m_canGoForward = false;

    QRect m_targetPixelRect;
    QRect m_appliedPixelRect;
    int m_radiusPx = 10;
    int m_appliedRadiusPx = -1;
    qreal m_appliedDpr = 0.0;
};
