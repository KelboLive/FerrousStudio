#pragma once

#include <QElapsedTimer>
#include <QObject>
#include <QPointer>
#include <QTimer>

#include <atomic>

class QQuickWindow;
class VideoProducer;

// Owns the producer, tracks rough numbers, drives the scripted evidence run,
// and captures both the Qt Quick scene and the desktop.
class SpikeController : public QObject
{
    Q_OBJECT

    Q_PROPERTY(QObject *producer READ producerObject CONSTANT)
    Q_PROPERTY(QString producerInfo READ producerInfo NOTIFY statsChanged)
    Q_PROPERTY(QString statsText READ statsText NOTIFY statsChanged)
    Q_PROPERTY(QString formatName READ formatName NOTIFY statsChanged)
    Q_PROPERTY(bool demo READ demo CONSTANT)

public:
    explicit SpikeController(QObject *parent = nullptr);
    ~SpikeController() override;

    QObject *producerObject() const;
    VideoProducer *producer() const { return m_producer; }

    QString producerInfo() const;
    QString statsText() const { return m_statsText; }
    QString formatName() const;
    bool demo() const { return m_demo; }

    void setDemo(bool demo) { m_demo = demo; }
    void setOutputDir(const QString &directory);
    void setInitialFormat(const QString &name);
    void setCaptureEnabled(bool enabled) { m_captureEnabled = enabled; }
    void setScreenOnlyCaptures(bool enabled) { m_screenOnlyCaptures = enabled; }

    Q_INVOKABLE void attach(QObject *windowObject);
    Q_INVOKABLE void setFormat(const QString &name);
    Q_INVOKABLE void capture(const QString &name);
    Q_INVOKABLE void quit();

    void startDemo();
    void shutdown();

signals:
    void statsChanged();

    // Demo choreography, handled by Main.qml.
    void demoOpenPopup();
    void demoClosePopup();
    void demoOpenCombo();
    void demoCloseCombo();
    void demoShowFloating();
    void demoHideFloating();
    void demoNarrow();
    void demoWide();

private slots:
    void onStatsTick();

private:
    bool captureDesktop(const QString &path);
    void captureState(const QString &name);

    QPointer<QQuickWindow> m_window;
    VideoProducer *m_producer = nullptr;

    QTimer m_statsTimer;
    QTimer m_heartbeat;
    QElapsedTimer m_clock;

    qint64 m_lastHeartbeatNs = 0;
    qint64 m_lastStatsMs = 0;
    double m_uiMaxGapMs = 0.0;
    double m_qtFps = 0.0;
    std::atomic<quint64> m_qtFrameCount{0};
    quint64 m_lastQtFrames = 0;

    QString m_outputDir;
    QString m_initialFormat = QStringLiteral("bgra8");
    QString m_statsText;
    bool m_demo = false;
    bool m_captureEnabled = true;
    bool m_screenOnlyCaptures = false;
    bool m_shuttingDown = false;
};
