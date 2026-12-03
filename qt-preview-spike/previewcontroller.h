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
// into physical pixels, and drives the D3D11 renderer.
class PreviewController : public QObject
{
    Q_OBJECT
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(double uiMaxGapMs READ uiMaxGapMs NOTIFY statsChanged)
    Q_PROPERTY(QString mappingText READ mappingText NOTIFY statsChanged)
    Q_PROPERTY(QString rendererInfo READ rendererInfo NOTIFY statsChanged)

public:
    explicit PreviewController(QObject *parent = nullptr);
    ~PreviewController() override;

    double fps() const { return m_fps; }
    double uiMaxGapMs() const { return m_uiMaxGapMs; }
    QString mappingText() const { return m_mappingText; }
    QString rendererInfo() const { return m_rendererInfo; }

    void setShotsDir(const QString &dir) { m_shotsDir = dir; }

    Q_INVOKABLE void attach(QObject *windowObject, QQuickItem *item);
    Q_INVOKABLE bool capture(const QString &name);

    bool eventFilter(QObject *watched, QEvent *event) override;

signals:
    void statsChanged();

private:
    void createChildWindow();
    void destroyChildWindow();
    void updateGeometry();
    void onTrackTick();
    void onStatsTick();
    void shutdown();
    void setMappingText(const QString &text);

    QPointer<QQuickWindow> m_window;
    QPointer<QQuickItem> m_item;
    HWND m_parentHwnd = nullptr;
    HWND m_childHwnd = nullptr;
    bool m_classRegistered = false;
    bool m_attached = false;
    bool m_shuttingDown = false;
    bool m_rendererStarted = false;
    bool m_childShown = false;

    D3DRenderer m_renderer;
    QTimer m_trackTimer;
    QTimer m_statsTimer;
    QElapsedTimer m_heartbeatClock;
    qint64 m_lastHeartbeatNs = 0;
    bool m_inCapture = false;

    QRect m_lastPixelRect;
    int m_lastRadiusPx = -1;
    double m_fps = 0.0;
    double m_uiMaxGapMs = 0.0;
    QString m_mappingText = QStringLiteral("not attached");
    QString m_rendererInfo = QStringLiteral("renderer not started");
    QString m_shotsDir;
};
