#pragma once

#include <QElapsedTimer>
#include <QObject>
#include <QPointer>
#include <QRect>
#include <QString>
#include <QTimer>

#include <windows.h>

#include "d3drenderer.h"

class QQuickItem;
class QQuickWindow;

// Owns the native child HWND, tracks the QML placeholder geometry and maps it
// into physical pixels, then drives the D3D11 gradient renderer.
//
// Copied from qt-preview-spike/previewcontroller.* and adapted to the shell:
// - hidden until the renderer reports its first successful Present;
// - a public `enabled` switch so the preview is optional;
// - corner radius follows the active theme;
// - PrintWindow capture helpers used by the --verify run.
class PreviewController : public QObject
{
    Q_OBJECT
    Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY enabledChanged)
    Q_PROPERTY(bool active READ active NOTIFY statsChanged)
    Q_PROPERTY(bool presented READ presented NOTIFY statsChanged)
    Q_PROPERTY(double cornerRadius READ cornerRadius WRITE setCornerRadius NOTIFY statsChanged)
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(QString mappingText READ mappingText NOTIFY statsChanged)
    Q_PROPERTY(QString rendererInfo READ rendererInfo NOTIFY statsChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statsChanged)

public:
    explicit PreviewController(QObject *parent = nullptr);
    ~PreviewController() override;

    bool enabled() const { return m_enabled; }
    bool active() const { return m_childShown; }
    bool presented() const { return m_presented; }
    double cornerRadius() const { return m_cornerRadius; }
    double fps() const { return m_fps; }
    QString mappingText() const { return m_mappingText; }
    QString rendererInfo() const { return m_rendererInfo; }
    QString statusText() const { return m_statusText; }

    void setEnabled(bool enabled);
    void setCornerRadius(double radius);
    void setShotsDir(const QString &dir) { m_shotsDir = dir; }

    Q_INVOKABLE void attach(QObject *windowObject, QQuickItem *item);
    Q_INVOKABLE bool capture(const QString &name);
    Q_INVOKABLE bool captureChild(const QString &name);

    bool eventFilter(QObject *watched, QEvent *event) override;

signals:
    void enabledChanged();
    void statsChanged();

private:
    void createChildWindow();
    void destroyChildWindow();
    void updateGeometry();
    void onTrackTick();
    void onStatsTick();
    void shutdown();
    void setActive(bool active);
    void setMappingText(const QString &text);
    void setStatusText(const QString &text);

    QPointer<QQuickWindow> m_window;
    QPointer<QQuickItem> m_item;
    HWND m_parentHwnd = nullptr;
    HWND m_childHwnd = nullptr;
    bool m_classRegistered = false;
    bool m_attached = false;
    bool m_shuttingDown = false;
    bool m_enabled = true;
    bool m_rendererStarted = false;
    bool m_rendererFailed = false;
    bool m_childShown = false;
    bool m_presented = false;

    D3DRenderer m_renderer;
    QTimer m_trackTimer;
    QTimer m_statsTimer;
    QElapsedTimer m_heartbeatClock;
    qint64 m_lastHeartbeatNs = 0;

    QRect m_lastPixelRect;
    int m_lastRadiusPx = -1;
    double m_cornerRadius = 8.0;
    double m_fps = 0.0;
    double m_uiMaxGapMs = 0.0;
    QString m_mappingText = QStringLiteral("not attached");
    QString m_rendererInfo = QStringLiteral("renderer not started");
    QString m_statusText = QStringLiteral("preview stopped");
    QString m_shotsDir;
};
