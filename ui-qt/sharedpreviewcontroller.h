#pragma once

#include <QObject>
#include <QString>
#include <QTimer>

class VideoProducer;

// Owns the off-Qt D3D11 shared-texture producer for the default preview path
// and exposes its state to QML. The actual drawing is done by TextureItem,
// which imports the published NT handle on Qt's RHI device.
class SharedPreviewController : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY enabledChanged)
    Q_PROPERTY(bool active READ active NOTIFY statsChanged)
    Q_PROPERTY(double fps READ fps NOTIFY statsChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statsChanged)
    Q_PROPERTY(QString producerInfo READ producerInfo NOTIFY statsChanged)
    Q_PROPERTY(QString formatName READ formatName NOTIFY statsChanged)
    Q_PROPERTY(QObject *producer READ producer CONSTANT)

public:
    explicit SharedPreviewController(QObject *parent = nullptr);

    bool enabled() const { return m_enabled; }
    bool active() const { return m_active; }
    double fps() const { return m_fps; }
    QString statusText() const { return m_statusText; }
    QString producerInfo() const { return m_producerInfo; }
    QString formatName() const;
    QObject *producer() const;

    void setEnabled(bool enabled);

    // Diagnostic: switch the producer format without restarting the shell.
    // Accepted: "bgra8" (default), "rgba16f", "rgba8".
    Q_INVOKABLE void setFormat(const QString &name);

signals:
    void enabledChanged();
    void statsChanged();

private slots:
    void onStatsTick();

private:
    VideoProducer *m_producer = nullptr;
    QTimer m_statsTimer;
    bool m_enabled = true;
    bool m_active = false;
    double m_fps = 0.0;
    QString m_statusText = QStringLiteral("shared texture starting");
    QString m_producerInfo = QStringLiteral("producer not started");
};
