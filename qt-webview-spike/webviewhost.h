#pragma once

#include <QElapsedTimer>
#include <QImage>
#include <QJsonObject>
#include <QObject>
#include <QPoint>
#include <QPointF>
#include <QRect>
#include <QString>
#include <QStringList>
#include <QTimer>

#include <functional>

#include <windows.h>
#include <wrl.h>
#include <WebView2.h>

class QQuickItem;
class QQuickWindow;

// Hosts a windowed WebView2 controller as a native child of a Qt Quick window.
// The QML item named "browserDock" defines the target rectangle; this class
// keeps the native HWND on top of it in physical pixels, clips it to a rounded
// region, and drives the automated evidence run.
class WebViewHost : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString status READ status NOTIFY statsChanged)
    Q_PROPERTY(QString runtimeVersion READ runtimeVersion NOTIFY statsChanged)
    Q_PROPERTY(QString mappingText READ mappingText NOTIFY statsChanged)
    Q_PROPERTY(QString timingText READ timingText NOTIFY statsChanged)
    Q_PROPERTY(QString inputLog READ inputLog NOTIFY statsChanged)
    Q_PROPERTY(bool webReady READ webReady NOTIFY webReadyChanged)

public:
    explicit WebViewHost(QObject *parent = nullptr);
    ~WebViewHost() override;

    void configure(const QString &phase, const QString &shotsDir, bool darkBackground,
                   int dwellMs, bool hideUntilReady = false);

    Q_INVOKABLE void attach(QObject *windowObject, QQuickItem *dockItem,
                            QQuickItem *qmlProbe);
    Q_INVOKABLE void reload();
    Q_INVOKABLE void focusWeb();
    Q_INVOKABLE void focusQmlProbe();
    Q_INVOKABLE void captureNow(const QString &name);

    QString status() const { return m_status; }
    QString runtimeVersion() const { return m_runtimeVersion; }
    QString mappingText() const { return m_mappingText; }
    QString timingText() const { return m_timingText; }
    QString inputLog() const { return m_inputLog.join(QLatin1Char('\n')); }
    bool webReady() const { return m_webReady; }

    void shutdown();

signals:
    void statsChanged();
    void webReadyChanged();

protected:
    bool eventFilter(QObject *watched, QEvent *event) override;

private:
    template <typename T>
    using ComPtr = Microsoft::WRL::ComPtr<T>;

    void createEnvironment();
    void onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *environment);
    void onControllerCreated(HRESULT result, ICoreWebView2Controller *controller);
    void onNavigationCompleted(bool success);
    void updateGeometry();
    void locateWebViewHwnd();
    void applyRoundedRegion(int width, int height, int radiusPx);
    bool isWindowVisible() const;

    void setStatus(const QString &status);
    void appendInputLog(const QString &line);
    void setTimingText(const QString &text);

    // Evidence / automation.
    void startFlashProbe();
    void stopFlashProbe();
    void onFlashTick();
    void beginAutomation();
    void autoStepPage();
    void autoStepPopup();
    void autoStepInput();
    void autoAfterWebInput();
    void autoAfterQmlInput();
    void autoAfterSecondWebInput();
    void autoResizeStart();
    void onResizeTick();
    void autoFinish();

    bool capture(const QString &name);
    QImage captureScreenRect(const QRect &rect) const;
    QImage capturePrintWindow(const QRect &rect) const;
    QRect childScreenRect() const;
    QPoint screenPointForScene(const QPointF &scenePoint) const;
    QPoint screenPointForItem(QQuickItem *item) const;
    QPoint webViewCenterScreen() const;

    void requestStats(const std::function<void(const QJsonObject &)> &callback);
    void activateWindow();
    void clickAt(const QPoint &screenPoint);
    void wheelAt(const QPoint &screenPoint, int notches);
    void typeText(const QString &text);
    void waitThen(int ms, const std::function<void()> &fn);

    void pulseDockWidthViaQml();

    QQuickWindow *m_window = nullptr;
    QQuickItem *m_dockItem = nullptr;
    QQuickItem *m_qmlProbe = nullptr;

    HWND m_parentHwnd = nullptr;
    HWND m_regionHwnd = nullptr;

    ComPtr<ICoreWebView2Environment> m_environment;
    ComPtr<ICoreWebView2Controller> m_controller;
    ComPtr<ICoreWebView2Controller3> m_controller3;
    ComPtr<ICoreWebView2> m_webview;

    QTimer m_trackTimer;
    QTimer m_flashTimer;
    QTimer m_resizeTimer;

    QString m_phase = QStringLiteral("interactive");
    QString m_shotsDir;
    QString m_userDataDir;
    QString m_webDir;
    QString m_status = QStringLiteral("waiting for QML attach");
    QString m_runtimeVersion = QStringLiteral("unknown");
    QString m_mappingText;
    QString m_timingText;
    QStringList m_inputLog;
    QString m_pageUrl;

    bool m_darkBackground = true;
    bool m_hideUntilReady = false;
    bool m_attached = false;
    bool m_shuttingDown = false;
    bool m_webReady = false;
    bool m_revealReady = false;
    bool m_autoStarted = false;
    bool m_autoRun = false;
    bool m_flashProbeActive = false;

    QRect m_dockPixelRect;
    QRect m_appliedPixelRect;
    int m_radiusPx = 12;
    int m_appliedRadiusPx = -1;
    qreal m_appliedDpr = 0.0;
    int m_resizeStep = 0;

    QElapsedTimer m_startupClock;
    QElapsedTimer m_flashClock;
    QElapsedTimer m_shutdownClock;
    qint64 m_msEnvironment = -1;
    qint64 m_msController = -1;
    qint64 m_msNavigation = -1;

    // Flash probe accumulators.
    int m_flashFrames = 0;
    double m_flashMaxWhite = 0.0;
    double m_flashMaxLuma = 0.0;
    double m_flashFirstLuma = 0.0;
    QImage m_flashFirst;
    QImage m_flashPeak;

    // Input evidence.
    QJsonObject m_statsAfterWeb;
    QJsonObject m_statsAfterQml;
    QJsonObject m_statsAfterWeb2;
    QString m_qmlTextAfterTyping;
    bool m_qmlFocusAfterWeb = false;
    int m_dwellMs = 0;
};
