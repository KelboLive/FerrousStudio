#pragma once

#include <QElapsedTimer>
#include <QObject>
#include <QString>
#include <QTimer>

class EngineBridge;
class EnginePreviewSource;
class VideoProducer;

// Chooses which shared-texture producer the Preview dock draws:
//
//   1. the engine's shared D3D12 ring (BGRA8) once it is enabled and frames
//      actually arrive;
//   2. the local synthetic D3D11 gradient producer while the engine starts,
//      is unsupported, has a mismatched adapter LUID, or stalls;
//   3. the child-HWND preview (PreviewController) if both texture paths fail
//      (signalled as nativeFallbackRequested; Main.qml flips the switch).
//
// The QML TextureItem binds `producer` to this object's `producer` property, so
// the switch is a normal binding update. TextureItem rebuilds its per-producer
// scene-graph resources when the object changes.
class SharedPreviewController : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY enabledChanged)
    Q_PROPERTY(bool active READ active NOTIFY statsChanged)
    Q_PROPERTY(bool enginePath READ enginePath NOTIFY statsChanged)
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statsChanged)
    Q_PROPERTY(QString producerInfo READ producerInfo NOTIFY statsChanged)
    Q_PROPERTY(QString formatName READ formatName NOTIFY statsChanged)
    Q_PROPERTY(QString pathText READ pathText NOTIFY statsChanged)
    Q_PROPERTY(quint64 generation READ generation NOTIFY statsChanged)
    Q_PROPERTY(int width READ width NOTIFY statsChanged)
    Q_PROPERTY(int height READ height NOTIFY statsChanged)
    Q_PROPERTY(QObject *producer READ producer NOTIFY producerChanged)
    Q_PROPERTY(QObject *localProducer READ localProducer CONSTANT)
    Q_PROPERTY(QObject *engineProducer READ engineProducer CONSTANT)

public:
    explicit SharedPreviewController(EngineBridge *bridge = nullptr,
                                     QObject *parent = nullptr);

    bool enabled() const { return m_enabled; }
    bool active() const { return m_active; }
    bool enginePath() const { return m_enginePath; }
    double fps() const { return m_fps; }
    QString statusText() const { return m_statusText; }
    QString producerInfo() const { return m_producerInfo; }
    QString formatName() const;
    QString pathText() const;
    quint64 generation() const;
    int width() const;
    int height() const;
    QObject *producer() const;
    QObject *localProducer() const;
    QObject *engineProducer() const;

    EnginePreviewSource *engineSource() const { return m_engine; }

    void setEnabled(bool enabled);

    // Diagnostic: switch the local producer format without restarting the
    // shell. Accepted: "bgra8" (default), "rgba16f", "rgba8". The engine path
    // is BGRA8-only; the local format is kept for the fallback.
    Q_INVOKABLE void setFormat(const QString &name);

signals:
    void enabledChanged();
    void statsChanged();
    void producerChanged();
    // Both GPU texture paths are unavailable; Main.qml should show the
    // child-HWND fallback instead of a permanent black rectangle.
    void nativeFallbackRequested();

private slots:
    void onStatsTick();

private:
    VideoProducer *m_local = nullptr;
    EnginePreviewSource *m_engine = nullptr;
    QTimer m_statsTimer;
    QElapsedTimer m_started;

    bool m_enabled = true;
    bool m_active = false;
    bool m_enginePath = false;
    bool m_nativeRequested = false;
    double m_fps = 0.0;
    QString m_statusText = QStringLiteral("shared texture starting");
    QString m_producerInfo = QStringLiteral("producer not started");
};
