#include "mixerbridge.h"

#include "enginebridge.h"

#include <QDebug>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>

#include <algorithm>
#include <cmath>

namespace {

constexpr int kFocusedMeterMs = 33;    // ~30 Hz while the window is active
constexpr int kUnfocusedMeterMs = 100; // 10 Hz while it is not
constexpr int kStatePollMs = 1000;     // 1 Hz slow state (README: 1-4 Hz)
constexpr int kFlushMs = 50;           // fader drag coalescing

constexpr double kMinDb = -60.0;
constexpr double kMaxDb = 6.0;

} // namespace

MixerBridge::MixerBridge(EngineBridge *engine, QObject *parent)
    : QAbstractListModel(parent), m_engine(engine)
{
    m_meterTimer.setInterval(kFocusedMeterMs);
    m_meterTimer.setTimerType(Qt::PreciseTimer);
    connect(&m_meterTimer, &QTimer::timeout, this, &MixerBridge::pollMeters);

    m_stateTimer.setInterval(kStatePollMs);
    connect(&m_stateTimer, &QTimer::timeout, this, &MixerBridge::pollState);

    m_flushTimer.setSingleShot(true);
    m_flushTimer.setInterval(kFlushMs);
    connect(&m_flushTimer, &QTimer::timeout, this, &MixerBridge::flushVolumes);

    if (m_engine != nullptr) {
        m_engineEpoch = m_engine->engineEpoch();
        connect(m_engine, &EngineBridge::statusChanged, this,
                &MixerBridge::onEngineStatusChanged);
        connect(m_engine, &EngineBridge::audioDevicesLoaded, this,
                &MixerBridge::onAudioDevices);
    }

    onEngineStatusChanged();
}

bool MixerBridge::available() const
{
    return m_engine != nullptr && m_engine->audioFfiAvailable();
}

int MixerBridge::rowCount(const QModelIndex &parent) const
{
    if (parent.isValid())
        return 0;
    return static_cast<int>(m_rows.size());
}

QVariant MixerBridge::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Row &row = m_rows.at(index.row());

    switch (role) {
    case IdRole: return row.id;
    case NameRole: return row.name;
    case KindRole: return row.kind;
    case KindLabelRole: return kindLabel(row.kind);
    case VolumeRole: return std::pow(10.0, row.volumeDb / 20.0);
    case VolumeDbRole: return row.volumeDb;
    case GainTextRole: return dbText(row.volumeDb);
    case MutedRole: return row.muted;
    case ActiveRole: return row.active;
    case MonitorRole: return row.monitor;
    case MonitorLabelRole:
        return row.monitor == 0 ? QStringLiteral("OFF")
               : row.monitor == 1 ? QStringLiteral("ONLY") : QStringLiteral("MON+OUT");
    case TracksRole: return static_cast<int>(row.tracks);
    case TracksLabelRole: {
        QStringList labels;
        for (int bit = 0; bit < m_trackCount && bit < 6; ++bit) {
            if (row.tracks & (1u << bit))
                labels << QStringLiteral("T%1").arg(bit + 1);
        }
        return labels.isEmpty() ? QStringLiteral("no tracks") : labels.join(QLatin1Char(' '));
    }
    case DelayMsRole: return static_cast<int>(row.delayMs);
    case BufferedMsRole: return row.bufferedMs;
    case PeakRole: return row.peak;
    case RmsRole: return row.rms;
    case HeldRole: return row.held;
    case PeakTextRole: return dbText(toDb(row.peak));
    case HeldTextRole: return dbText(toDb(row.held));
    default: return {};
    }
}

QHash<int, QByteArray> MixerBridge::roleNames() const
{
    return {
        { IdRole, "channelId" },
        { NameRole, "name" },
        { KindRole, "kind" },
        { KindLabelRole, "kindLabel" },
        { VolumeRole, "volume" },
        { VolumeDbRole, "volumeDb" },
        { GainTextRole, "gainText" },
        { MutedRole, "muted" },
        { ActiveRole, "active" },
        { MonitorRole, "monitor" },
        { MonitorLabelRole, "monitorLabel" },
        { TracksRole, "tracks" },
        { TracksLabelRole, "tracksLabel" },
        { DelayMsRole, "delayMs" },
        { BufferedMsRole, "bufferedMs" },
        { PeakRole, "peak" },
        { RmsRole, "rms" },
        { HeldRole, "held" },
        { PeakTextRole, "peakText" },
        { HeldTextRole, "heldText" },
    };
}

QString MixerBridge::kindLabel(int kind)
{
    switch (kind) {
    case FERROUS_AUDIO_KIND_DESKTOP: return QStringLiteral("DESKTOP");
    case FERROUS_AUDIO_KIND_MIC: return QStringLiteral("MIC/AUX");
    case FERROUS_AUDIO_KIND_SOUNDBOARD: return QStringLiteral("SOUNDBOARD");
    case FERROUS_AUDIO_KIND_DEVICE: return QStringLiteral("DEVICE");
    default: return QStringLiteral("SOURCE");
    }
}

double MixerBridge::toDb(double linear)
{
    if (linear <= 0.000001)
        return -120.0;
    return 20.0 * std::log10(linear);
}

QString MixerBridge::dbText(double db)
{
    if (db <= -119.0)
        return QStringLiteral("-∞ dB");
    return QStringLiteral("%1 dB").arg(db, 0, 'f', 1);
}

QString MixerBridge::masterPeakText() const
{
    return dbText(toDb(m_masterPeak));
}

QString MixerBridge::masterRmsText() const
{
    return dbText(toDb(m_masterRms));
}

void MixerBridge::setLastError(const QString &error)
{
    if (m_lastError == error) {
        emit statusChanged();
        return;
    }
    m_lastError = error;
    qWarning().noquote() << "[mixer]" << error;
    emit statusChanged();
}

void MixerBridge::updateStatus()
{
    QString status;
    if (!available())
        status = QStringLiteral("mixer: audio FFI unavailable");
    else if (m_rows.isEmpty())
        status = QStringLiteral("mixer: waiting for channels");
    else
        status = QStringLiteral("mixer: %1 ch · %2 Hz meters").arg(m_rows.size()).arg(m_meterHz);
    if (status != m_statusText) {
        m_statusText = status;
        emit statusChanged();
    }
}

void MixerBridge::updateMeterInterval()
{
    const int hz = m_windowActive ? 30 : 10;
    const int interval = m_windowActive ? kFocusedMeterMs : kUnfocusedMeterMs;
    if (m_meterTimer.interval() != interval)
        m_meterTimer.setInterval(interval);
    if (m_meterHz != hz) {
        m_meterHz = hz;
        emit meterRateChanged();
        updateStatus();
    }
}

void MixerBridge::setWindowActive(bool active)
{
    if (m_windowActive == active)
        return;
    m_windowActive = active;
    updateMeterInterval();
}

void MixerBridge::onEngineStatusChanged()
{
    if (m_engine == nullptr)
        return;

    const quint64 epoch = m_engine->engineEpoch();
    if (epoch != m_engineEpoch) {
        m_engineEpoch = epoch;
        m_devicesRequested = false;
        m_selectedDevicesText.clear();
        m_devicesStatus = QStringLiteral("devices not loaded");
        m_outputDevices.clear();
        m_inputDevices.clear();
        if (!m_rows.isEmpty()) {
            beginResetModel();
            m_rows.clear();
            m_strips.clear();
            endResetModel();
            emit countChanged();
        }
        setMasterLevels(FerrousAudioLevels{});
        emit devicesChanged();
    }

    const bool ready = m_engine->ready() && available();
    if (ready) {
        updateMeterInterval();
        if (!m_meterTimer.isActive())
            m_meterTimer.start();
        if (!m_stateTimer.isActive())
            m_stateTimer.start();
        if (!m_devicesRequested) {
            m_devicesRequested = true;
            refreshDevices();
        }
    } else {
        m_meterTimer.stop();
        m_stateTimer.stop();
    }
    updateStatus();
    emit statusChanged();
}

bool MixerBridge::idsMatch(const QVector<FerrousAudioStrip> &strips) const
{
    if (strips.size() != m_rows.size())
        return false;
    for (int i = 0; i < strips.size(); ++i) {
        if (QString::fromUtf8(strips.at(i).channel.id) != m_rows.at(i).id)
            return false;
    }
    return true;
}

void MixerBridge::rebuild(const QVector<FerrousAudioStrip> &strips)
{
    beginResetModel();
    m_rows.clear();
    m_rows.reserve(strips.size());
    for (const FerrousAudioStrip &strip : strips) {
        Row row;
        row.id = QString::fromUtf8(strip.channel.id);
        row.name = QString::fromUtf8(strip.channel.name);
        row.kind = strip.channel.kind;
        row.volumeDb = toDb(strip.channel.volume);
        row.muted = strip.channel.muted != 0;
        row.active = strip.channel.active != 0;
        row.monitor = strip.channel.monitor;
        row.tracks = strip.channel.tracks;
        row.delayMs = strip.channel.delay_ms;
        row.peak = std::max(strip.levels.peak_l, strip.levels.peak_r);
        row.rms = std::max(strip.levels.rms_l, strip.levels.rms_r);
        row.held = std::max(strip.levels.held_l, strip.levels.held_r);
        m_rows.append(row);
    }
    endResetModel();
    emit countChanged();
    updateStatus();
}

void MixerBridge::pollMeters()
{
    if (m_engine == nullptr || !available()) {
        m_meterTimer.stop();
        return;
    }

    FerrousAudioLevels master{};
    const qint32 code = m_engine->audioSnapshot(&m_strips, &master);
    if (code != FERROUS_OK) {
        if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN
            || code == FERROUS_E_NOT_RUNNING) {
            return;
        }
        setLastError(QStringLiteral("audio_snapshot: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }

    if (!idsMatch(m_strips)) {
        rebuild(m_strips);
    } else {
        for (int i = 0; i < m_strips.size(); ++i) {
            const FerrousAudioStrip &strip = m_strips.at(i);
            Row &row = m_rows[i];
            QVector<int> roles;

            const double peak = std::max(strip.levels.peak_l, strip.levels.peak_r);
            const double rms = std::max(strip.levels.rms_l, strip.levels.rms_r);
            const double held = std::max(strip.levels.held_l, strip.levels.held_r);
            if (!qFuzzyCompare(peak + 1.0, row.peak + 1.0)) {
                row.peak = peak;
                roles << PeakRole << PeakTextRole;
            }
            if (!qFuzzyCompare(rms + 1.0, row.rms + 1.0)) {
                row.rms = rms;
                roles << RmsRole;
            }
            if (!qFuzzyCompare(held + 1.0, row.held + 1.0)) {
                row.held = held;
                roles << HeldRole << HeldTextRole;
            }
            if (row.active != (strip.channel.active != 0)) {
                row.active = strip.channel.active != 0;
                roles << ActiveRole;
            }
            const QString name = QString::fromUtf8(strip.channel.name);
            if (row.name != name) {
                row.name = name;
                roles << NameRole;
            }
            if (row.muted != (strip.channel.muted != 0)) {
                row.muted = strip.channel.muted != 0;
                roles << MutedRole;
            }
            if (row.monitor != strip.channel.monitor) {
                row.monitor = strip.channel.monitor;
                roles << MonitorRole << MonitorLabelRole;
            }
            if (row.tracks != strip.channel.tracks) {
                row.tracks = strip.channel.tracks;
                roles << TracksRole << TracksLabelRole;
            }
            if (row.delayMs != strip.channel.delay_ms) {
                row.delayMs = strip.channel.delay_ms;
                roles << DelayMsRole;
            }
            // A fader being dragged owns the value until the debounced write is
            // done; otherwise the engine's own value wins.
            const bool dragging = m_volumeOverride.contains(row.id);
            if (!dragging) {
                const double volumeDb = toDb(strip.channel.volume);
                if (std::abs(volumeDb - row.volumeDb) > 0.01) {
                    row.volumeDb = volumeDb;
                    roles << VolumeDbRole << VolumeRole << GainTextRole;
                }
            }

            if (!roles.isEmpty()) {
                const QModelIndex modelIndex = index(i, 0);
                emit dataChanged(modelIndex, modelIndex, roles);
            }
        }
    }

    setMasterLevels(master);
    emit metersChanged();

    m_snapshotText = QStringLiteral("strips=%1 master=%2")
                         .arg(m_strips.size())
                         .arg(master.valid != 0 ? "live" : "silent");
}

void MixerBridge::setMasterLevels(const FerrousAudioLevels &levels)
{
    const double peak = std::max(levels.peak_l, levels.peak_r);
    const double rms = std::max(levels.rms_l, levels.rms_r);
    const double held = std::max(levels.held_l, levels.held_r);
    if (qFuzzyCompare(peak + 1.0, m_masterPeak + 1.0)
        && qFuzzyCompare(rms + 1.0, m_masterRms + 1.0)
        && qFuzzyCompare(held + 1.0, m_masterHeld + 1.0)) {
        return;
    }
    m_masterPeak = peak;
    m_masterRms = rms;
    m_masterHeld = held;
    emit masterChanged();
}

void MixerBridge::pollState()
{
    if (m_engine == nullptr || !available())
        return;
    QString json;
    const qint32 code = m_engine->audioStateJson(&json);
    if (code != FERROUS_OK) {
        if (code != FERROUS_E_BUSY && code != FERROUS_E_AGAIN
            && code != FERROUS_E_NOT_RUNNING) {
            setLastError(QStringLiteral("audio_state_json: %1 - %2")
                             .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        }
        return;
    }
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        setLastError(QStringLiteral("audio_state_json returned malformed JSON"));
        return;
    }
    const QJsonObject object = document.object();
    const int maxTracks = object.value(QStringLiteral("max_tracks")).toInt(m_trackCount);
    QJsonObject devices = object.value(QStringLiteral("selected_devices")).toObject();

    QStringList selected;
    const auto addDevice = [&selected](const QString &label, const QJsonValue &value) {
        if (value.isString() && !value.toString().isEmpty())
            selected << label + QStringLiteral(": ") + value.toString();
    };
    addDevice(QStringLiteral("desktop"), devices.value(QStringLiteral("desktop")));
    addDevice(QStringLiteral("mic"), devices.value(QStringLiteral("mic")));
    addDevice(QStringLiteral("monitor"), devices.value(QStringLiteral("monitor")));
    const QString selectedText = selected.isEmpty()
                                     ? QStringLiteral("no selected devices")
                                     : selected.join(QStringLiteral(" · "));

    bool stateChangedNow = false;
    if (maxTracks != m_trackCount) {
        m_trackCount = maxTracks;
        stateChangedNow = true;
        if (!m_rows.isEmpty()) {
            emit dataChanged(index(0, 0), index(static_cast<int>(m_rows.size()) - 1, 0),
                             { TracksLabelRole });
        }
    }
    if (selectedText != m_selectedDevicesText) {
        m_selectedDevicesText = selectedText;
        stateChangedNow = true;
    }

    const QJsonArray channels = object.value(QStringLiteral("channels")).toArray();
    for (const auto &value : channels) {
        const QJsonObject channel = value.toObject();
        const QString id = channel.value(QStringLiteral("id")).toString();
        const int row = indexOfId(id);
        if (row < 0)
            continue;
        const double buffered = channel.value(QStringLiteral("buffered_ms")).toDouble(0.0);
        if (std::abs(buffered - m_rows.at(row).bufferedMs) > 0.05) {
            m_rows[row].bufferedMs = buffered;
            const QModelIndex modelIndex = index(row, 0);
            emit dataChanged(modelIndex, modelIndex, { BufferedMsRole });
        }
    }

    if (stateChangedNow)
        emit stateChanged();
}

void MixerBridge::refreshDevices()
{
    if (m_engine == nullptr || !available()) {
        m_devicesStatus = QStringLiteral("device enumeration unavailable");
        emit devicesChanged();
        return;
    }
    m_devicesStatus = QStringLiteral("loading devices…");
    emit devicesChanged();
    m_engine->requestAudioDevices();
}

void MixerBridge::onAudioDevices(const QString &json, const QString &error)
{
    if (!error.isEmpty()) {
        m_devicesStatus = QStringLiteral("devices: ") + error;
        emit devicesChanged();
        return;
    }
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        m_devicesStatus = QStringLiteral("devices: malformed JSON");
        emit devicesChanged();
        return;
    }
    const QJsonObject object = document.object();
    QStringList outputs;
    for (const auto &value : object.value(QStringLiteral("outputs")).toArray())
        outputs << value.toString();
    QStringList inputs;
    for (const auto &value : object.value(QStringLiteral("inputs")).toArray())
        inputs << value.toString();
    m_outputDevices = outputs;
    m_inputDevices = inputs;
    m_devicesStatus = QStringLiteral("%1 outputs · %2 inputs")
                          .arg(outputs.size())
                          .arg(inputs.size());
    emit devicesChanged();
}

int MixerBridge::indexOfId(const QString &id) const
{
    for (int i = 0; i < m_rows.size(); ++i) {
        if (m_rows.at(i).id == id)
            return i;
    }
    return -1;
}

QString MixerBridge::channelIdAt(int row) const
{
    if (row < 0 || row >= m_rows.size())
        return {};
    return m_rows.at(row).id;
}

double MixerBridge::volumeDb(const QString &id) const
{
    const int row = indexOfId(id);
    return row < 0 ? 0.0 : m_rows.at(row).volumeDb;
}

QString MixerBridge::channelReport() const
{
    QJsonArray array;
    for (const Row &row : m_rows) {
        QJsonObject object{
            { "id", row.id },
            { "name", row.name },
            { "kind", kindLabel(row.kind) },
            { "volumeDb", row.volumeDb },
            { "muted", row.muted },
            { "active", row.active },
            { "monitor", row.monitor },
            { "tracks", static_cast<int>(row.tracks) },
            { "delayMs", static_cast<int>(row.delayMs) },
            { "peak", row.peak },
            { "rms", row.rms },
            { "held", row.held },
        };
        array.append(object);
    }
    return QString::fromUtf8(QJsonDocument(array).toJson(QJsonDocument::Compact));
}

void MixerBridge::setVolumeDb(const QString &id, double db)
{
    const int row = indexOfId(id);
    if (row < 0 || m_engine == nullptr)
        return;
    db = std::clamp(db, kMinDb, kMaxDb);
    m_rows[row].volumeDb = db;
    m_volumeOverride.insert(id);
    m_pendingVolumes[id] = static_cast<float>(std::pow(10.0, db / 20.0));
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, { VolumeRole, VolumeDbRole, GainTextRole });
    if (!m_flushTimer.isActive())
        m_flushTimer.start();
}

void MixerBridge::commitVolume(const QString &id)
{
    if (!m_pendingVolumes.contains(id))
        return;
    flushVolumes();
}

void MixerBridge::flushVolumes()
{
    if (m_engine == nullptr) {
        m_pendingVolumes.clear();
        m_volumeOverride.clear();
        return;
    }
    const auto pending = m_pendingVolumes;
    m_pendingVolumes.clear();
    for (auto it = pending.constBegin(); it != pending.constEnd(); ++it) {
        const qint32 code = m_engine->audioSetVolume(it.key(), it.value());
        if (code != FERROUS_OK) {
            setLastError(QStringLiteral("audio_set_volume(%1): %2 - %3")
                             .arg(it.key(), EngineBridge::codeName(code),
                                  m_engine->ffiError()));
        }
        // The write is applied by the engine atomically, so the next snapshot
        // returns the new value; stop overriding the row.
        m_volumeOverride.remove(it.key());
    }
}

void MixerBridge::setMuted(const QString &id, bool muted)
{
    const int row = indexOfId(id);
    if (row < 0 || m_engine == nullptr)
        return;
    const qint32 code = m_engine->audioSetMuted(id, muted);
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_set_muted(%1): %2 - %3")
                         .arg(id, EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    m_rows[row].muted = muted;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, { MutedRole });
}

void MixerBridge::setMonitor(const QString &id, int mode)
{
    const int row = indexOfId(id);
    if (row < 0 || m_engine == nullptr)
        return;
    if (mode < 0 || mode > 2)
        return;
    const qint32 code = m_engine->audioSetMonitor(id, static_cast<quint8>(mode));
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_set_monitor(%1): %2 - %3")
                         .arg(id, EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    m_rows[row].monitor = mode;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, { MonitorRole, MonitorLabelRole });
}

void MixerBridge::setTracks(const QString &id, int mask)
{
    const int row = indexOfId(id);
    if (row < 0 || m_engine == nullptr)
        return;
    const quint32 tracks = static_cast<quint32>(mask) & 0x3fu;
    const qint32 code = m_engine->audioSetTracks(id, tracks);
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_set_tracks(%1): %2 - %3")
                         .arg(id, EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    m_rows[row].tracks = tracks;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, { TracksRole, TracksLabelRole });
}

void MixerBridge::setDelayMs(const QString &id, int delayMs)
{
    const int row = indexOfId(id);
    if (row < 0 || m_engine == nullptr)
        return;
    const quint32 clamped = static_cast<quint32>(std::clamp(delayMs, 0, 5000));
    const qint32 code = m_engine->audioSetDelayMs(id, clamped);
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_set_delay_ms(%1): %2 - %3")
                         .arg(id, EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    m_rows[row].delayMs = clamped;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, { DelayMsRole });
}

double MixerBridge::engineVolumeDb(const QString &id)
{
    if (m_engine == nullptr)
        return -120.0;
    QString json;
    const qint32 code = m_engine->audioStateJson(&json);
    if (code != FERROUS_OK)
        return -120.0;
    const QJsonObject object = QJsonDocument::fromJson(json.toUtf8()).object();
    for (const auto &value : object.value(QStringLiteral("channels")).toArray()) {
        const QJsonObject channel = value.toObject();
        if (channel.value(QStringLiteral("id")).toString() == id)
            return toDb(channel.value(QStringLiteral("volume")).toDouble(0.0));
    }
    return -120.0;
}
