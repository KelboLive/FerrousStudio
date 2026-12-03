#pragma once

#include <QAbstractListModel>
#include <QElapsedTimer>
#include <QHash>
#include <QObject>
#include <QSet>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>

#include <ferrous.h>

class EngineBridge;

// Engine-backed audio mixer for the bottom Mixer dock.
//
// The bridge *is* the channel model (QAbstractListModel), so QML delegates bind
// to roles and never rebuild a JS array per tick.
//
// Meter policy (binding ABI rule):
//   * `ferrous_audio_snapshot` is called from exactly one QTimer, here, and
//     nowhere else. The engine's LevelTap::take() is destructive, so a second
//     reader would split the signal. `ferrous_audio_levels` and
//     `ferrous_audio_master_levels` are tooling-only and are not even resolved
//     by EngineBridge.
//   * The timer runs at 30 Hz while the main window is active and 10 Hz while
//     it is not, matching the egui shell's meter policy.
//   * The snapshot stride is sizeof(FerrousAudioStrip); EngineBridge grows its
//     buffer and re-polls when the channel count exceeds the capacity.
//
// Slow state (`ferrous_audio_state_json`) is polled at 1 Hz for buffered_ms,
// the track count and the selected device names. It is non-destructive.
//
// Fader drags are coalesced: the model updates immediately (the handle follows
// the pointer), but the FFI write is debounced to one call per channel per
// ~50 ms, plus an immediate flush on release (`commitVolume`).
class MixerBridge final : public QAbstractListModel
{
    Q_OBJECT
    Q_PROPERTY(bool available READ available NOTIFY statusChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)
    Q_PROPERTY(int channelCount READ rowCount NOTIFY countChanged)
    Q_PROPERTY(int meterHz READ meterHz NOTIFY meterRateChanged)
    Q_PROPERTY(int trackCount READ trackCount NOTIFY stateChanged)
    Q_PROPERTY(QString selectedDevicesText READ selectedDevicesText NOTIFY stateChanged)
    Q_PROPERTY(QStringList outputDevices READ outputDevices NOTIFY devicesChanged)
    Q_PROPERTY(QStringList inputDevices READ inputDevices NOTIFY devicesChanged)
    Q_PROPERTY(QString devicesStatus READ devicesStatus NOTIFY devicesChanged)
    // Master strip (track 1). Peak/RMS are linear; *Text is dB.
    Q_PROPERTY(double masterPeak READ masterPeak NOTIFY masterChanged)
    Q_PROPERTY(double masterRms READ masterRms NOTIFY masterChanged)
    Q_PROPERTY(double masterHeld READ masterHeld NOTIFY masterChanged)
    Q_PROPERTY(QString masterPeakText READ masterPeakText NOTIFY masterChanged)
    Q_PROPERTY(QString masterRmsText READ masterRmsText NOTIFY masterChanged)
    Q_PROPERTY(QString snapshotText READ snapshotText NOTIFY statusChanged)

public:
    enum Roles {
        IdRole = Qt::UserRole + 1,
        NameRole,
        KindRole,
        KindLabelRole,
        VolumeRole,
        VolumeDbRole,
        GainTextRole,
        MutedRole,
        ActiveRole,
        MonitorRole,
        MonitorLabelRole,
        TracksRole,
        TracksLabelRole,
        DelayMsRole,
        BufferedMsRole,
        PeakRole,
        RmsRole,
        HeldRole,
        PeakTextRole,
        HeldTextRole,
    };
    Q_ENUM(Roles)

    explicit MixerBridge(EngineBridge *engine, QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    bool available() const;
    QString statusText() const { return m_statusText; }
    QString lastError() const { return m_lastError; }
    int meterHz() const { return m_meterHz; }
    int trackCount() const { return m_trackCount; }
    QString selectedDevicesText() const { return m_selectedDevicesText; }
    QStringList outputDevices() const { return m_outputDevices; }
    QStringList inputDevices() const { return m_inputDevices; }
    QString devicesStatus() const { return m_devicesStatus; }
    double masterPeak() const { return m_masterPeak; }
    double masterRms() const { return m_masterRms; }
    double masterHeld() const { return m_masterHeld; }
    QString masterPeakText() const;
    QString masterRmsText() const;
    QString snapshotText() const { return m_snapshotText; }

    // Called by Main.qml when ApplicationWindow.active changes: 30 Hz focused,
    // 10 Hz unfocused.
    Q_INVOKABLE void setWindowActive(bool active);
    // Loads the OS device lists on the worker thread (never the GUI thread).
    Q_INVOKABLE void refreshDevices();

    Q_INVOKABLE void setVolumeDb(const QString &id, double db);
    // Flush the debounced fader write now (QML calls this on release).
    Q_INVOKABLE void commitVolume(const QString &id);
    Q_INVOKABLE void setMuted(const QString &id, bool muted);
    Q_INVOKABLE void setMonitor(const QString &id, int mode);
    Q_INVOKABLE void setTracks(const QString &id, int mask);
    Q_INVOKABLE void setDelayMs(const QString &id, int delayMs);

    Q_INVOKABLE QString channelIdAt(int row) const;
    Q_INVOKABLE double volumeDb(const QString &id) const;
    // Reads the slow state document and returns the channel volume in dB.
    // Non-destructive, so it is safe outside the meter timer (verify hook).
    Q_INVOKABLE double engineVolumeDb(const QString &id);
    Q_INVOKABLE QString channelReport() const;

signals:
    void statusChanged();
    void countChanged();
    void stateChanged();
    void masterChanged();
    void metersChanged();
    void devicesChanged();
    void meterRateChanged();

private:
    struct Row {
        QString id;
        QString name;
        int kind = 0;
        double volumeDb = 0.0;
        bool muted = false;
        bool active = false;
        int monitor = 0;
        quint32 tracks = 0;
        quint32 delayMs = 0;
        double bufferedMs = 0.0;
        double peak = 0.0;
        double rms = 0.0;
        double held = 0.0;
    };

    void onEngineStatusChanged();
    void pollMeters();
    void pollState();
    void onAudioDevices(const QString &json, const QString &error);
    bool idsMatch(const QVector<FerrousAudioStrip> &strips) const;
    void rebuild(const QVector<FerrousAudioStrip> &strips);
    int indexOfId(const QString &id) const;
    void flushVolumes();
    void setLastError(const QString &error);
    void updateStatus();
    void updateMeterInterval();
    void setMasterLevels(const FerrousAudioLevels &levels);
    static double toDb(double linear);
    static QString dbText(double db);
    static QString kindLabel(int kind);

    EngineBridge *m_engine = nullptr;
    QVector<Row> m_rows;
    QVector<FerrousAudioStrip> m_strips;

    QTimer m_meterTimer;
    QTimer m_stateTimer;
    QTimer m_flushTimer;

    QHash<QString, float> m_pendingVolumes;
    QSet<QString> m_volumeOverride;
    bool m_windowActive = true;
    int m_meterHz = 30;
    bool m_devicesRequested = false;

    int m_trackCount = 6;
    QString m_selectedDevicesText;
    QStringList m_outputDevices;
    QStringList m_inputDevices;
    QString m_devicesStatus = QStringLiteral("devices not loaded");
    double m_masterPeak = 0.0;
    double m_masterRms = 0.0;
    double m_masterHeld = 0.0;
    QString m_statusText;
    QString m_lastError;
    QString m_snapshotText;
    quint64 m_engineEpoch = 0;
};
