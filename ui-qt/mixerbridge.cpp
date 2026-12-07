#include "mixerbridge.h"

#include "enginebridge.h"

#include <QDebug>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QSettings>

#include <algorithm>
#include <cmath>

namespace {

constexpr int kFocusedMeterMs = 33;    // ~30 Hz while the window is active
constexpr int kUnfocusedMeterMs = 100; // 10 Hz while it is not
constexpr int kStatePollMs = 500;      // 2 Hz slow state (solo/master/devices)
constexpr int kLoudnessPollMs = 250;   // 4 Hz, non-destructive EBU R128 read
constexpr int kFlushMs = 50;           // fader drag coalescing

constexpr double kMinDb = -60.0;
constexpr double kMaxDb = 6.0;
constexpr double kLoudnessFloor = -70.0;
constexpr qint64 kLoudnessStaleMs = 5000;

} // namespace

MixerBridge::MixerBridge(EngineBridge *engine, QObject *parent)
    : QAbstractListModel(parent), m_engine(engine)
{
    m_meterTimer.setInterval(kFocusedMeterMs);
    m_meterTimer.setTimerType(Qt::PreciseTimer);
    connect(&m_meterTimer, &QTimer::timeout, this, &MixerBridge::pollMeters);

    m_stateTimer.setInterval(kStatePollMs);
    connect(&m_stateTimer, &QTimer::timeout, this, &MixerBridge::pollState);

    m_loudnessTimer.setInterval(kLoudnessPollMs);
    connect(&m_loudnessTimer, &QTimer::timeout, this, &MixerBridge::pollLoudness);

    m_flushTimer.setSingleShot(true);
    m_flushTimer.setInterval(kFlushMs);
    connect(&m_flushTimer, &QTimer::timeout, this, &MixerBridge::flushVolumes);

    if (m_engine != nullptr) {
        m_engineEpoch = m_engine->engineEpoch();
        connect(m_engine, &EngineBridge::statusChanged, this,
                &MixerBridge::onEngineStatusChanged);
        connect(m_engine, &EngineBridge::audioDevicesLoaded, this,
                &MixerBridge::onAudioDevices);
        connect(m_engine, &EngineBridge::audioDeviceSwitchFinished, this,
                &MixerBridge::onAudioDeviceSwitchFinished);
    }

    loadLoudnessTarget();
    onEngineStatusChanged();
}

bool MixerBridge::available() const
{
    return m_engine != nullptr && m_engine->audioFfiAvailable();
}

bool MixerBridge::soloFfiAvailable() const
{
    return m_engine != nullptr && m_engine->audioSoloFfiAvailable();
}

bool MixerBridge::masterVolumeFfiAvailable() const
{
    return m_engine != nullptr && m_engine->audioMasterVolumeFfiAvailable();
}

bool MixerBridge::deviceFfiAvailable() const
{
    return m_engine != nullptr && m_engine->audioDeviceFfiAvailable();
}

bool MixerBridge::masterMonitorAvailable() const
{
    return m_setMasterMonitor != nullptr;
}

bool MixerBridge::limiterAvailable() const
{
    return m_masterLimiter != nullptr;
}

QString MixerBridge::masterMonitorLabel() const
{
    switch (m_masterMonitorMode) {
    case 1: return QStringLiteral("Headphones only");
    case 2: return QStringLiteral("Headphones + stream");
    default: return QStringLiteral("Off");
    }
}

QString MixerBridge::masterMonitorStatus() const
{
    if (!masterMonitorAvailable())
        return QStringLiteral("master monitor: entry point missing");
    switch (m_masterMonitorMode) {
    case 1:
        return QStringLiteral("Master monitoring: headphones only \u2014 you hear the limited "
                              "master instead of the channels' own monitor mix.");
    case 2:
        return QStringLiteral("Master monitoring: headphones + stream \u2014 you hear the "
                              "channels' own monitor mix plus the limited master.");
    default:
        return QStringLiteral("Master monitoring: off \u2014 headphones play the channels' own "
                              "monitor mix.");
    }
}

double MixerBridge::limiterReductionFraction() const
{
    if (m_limiterReductionDb <= 0.0)
        return 0.0;
    return std::clamp(m_limiterReductionDb / kLimiterFullScaleDb, 0.0, 1.0);
}

QString MixerBridge::limiterThresholdText() const
{
    return QStringLiteral("%1 dB").arg(m_limiterThresholdDb, 0, 'f', 1);
}

QString MixerBridge::limiterReductionText() const
{
    return QStringLiteral("\u2212%1 dB").arg(m_limiterReductionDb, 0, 'f', 1);
}

QString MixerBridge::limiterStatus() const
{
    if (!limiterAvailable())
        return QStringLiteral("limiter: entry point missing");
    if (!m_limiterEnabled)
        return QStringLiteral("limiter: bypassed");
    if (m_limiterReductionDb <= 0.05)
        return QStringLiteral("limiter: %1 ceiling \u00b7 not limiting")
            .arg(limiterThresholdText());
    return QStringLiteral("limiter: %1 ceiling \u00b7 holding %2")
        .arg(limiterThresholdText(), limiterReductionText());
}

void MixerBridge::resolveAudioExtras()
{
    if (m_extrasResolved || m_engine == nullptr)
        return;
    // The engine DLL is loaded by EngineBridge with PreventUnloadHint; reopening the same path
    // only bumps its refcount, so this can never unload the module the engine runs in.
    const QString path = m_engine->libraryPath();
    if (path.isEmpty())
        return;
    if (m_extraLibrary == nullptr) {
        auto *library = new QLibrary(path, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        m_extraLibrary = library;
    }
    m_setMasterMonitor = reinterpret_cast<AudioSetMasterMonitorFn>(
        m_extraLibrary->resolve("ferrous_audio_set_master_monitor"));
    m_masterLimiter = reinterpret_cast<AudioMasterLimiterFn>(
        m_extraLibrary->resolve("ferrous_audio_master_limiter"));
    m_extrasResolved = true;
    qInfo().noquote() << "[mixer] master monitor FFI:"
                      << (m_setMasterMonitor != nullptr ? "present" : "missing")
                      << "| limiter FFI:"
                      << (m_masterLimiter != nullptr ? "present" : "missing");
    emit masterMonitorChanged();
    emit limiterChanged();
}

void MixerBridge::setMasterMonitorFromState(int mode)
{
    // A DLL that predates the field leaves the mode at Off and the key hidden
    // (`masterMonitorAvailable` is false), so no control is drawn for it.
    if (mode < 0 || mode > 2)
        mode = 0;
    if (m_masterMonitorMode == mode)
        return;
    m_masterMonitorMode = mode;
    emit masterMonitorChanged();
}

void MixerBridge::applyLimiterReading(const FerrousAudioMasterLimiter &reading)
{
    const bool enabled = reading.enabled != 0;
    const double threshold = reading.threshold_db;
    const double reduction = reading.reduction_db > 0.0 ? reading.reduction_db : 0.0;
    const bool changed = m_limiterEnabled != enabled
                         || std::abs(m_limiterThresholdDb - threshold) > 0.001
                         || std::abs(m_limiterReductionDb - reduction) > 0.02;
    m_limiterEnabled = enabled;
    m_limiterThresholdDb = threshold;
    m_limiterReductionDb = reduction;
    if (changed)
        emit limiterChanged();
}

void MixerBridge::clearLimiter()
{
    const bool had = !qFuzzyCompare(m_limiterReductionDb + 1.0, 1.0) || !m_limiterEnabled;
    m_limiterEnabled = true;
    m_limiterThresholdDb = -0.8;
    m_limiterReductionDb = 0.0;
    if (had)
        emit limiterChanged();
}

bool MixerBridge::loudnessAvailable() const
{
    return m_engine != nullptr && m_engine->loudnessFfiAvailable();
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
    case SoloRole: return row.solo;
    case SilencedBySoloRole: return anySolo() && !row.solo;
    case IntegratedRole: return row.integrated;
    case IntegratedValidRole: return row.integratedValid;
    case IntegratedTextRole: return lufsText(row.integrated, row.integratedValid, QStringLiteral("LUFS"));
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
        { SoloRole, "solo" },
        { SilencedBySoloRole, "silencedBySolo" },
        { IntegratedRole, "integrated" },
        { IntegratedValidRole, "integratedValid" },
        { IntegratedTextRole, "integratedText" },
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

double MixerBridge::toLinear(double db)
{
    return std::pow(10.0, db / 20.0);
}

QString MixerBridge::dbText(double db)
{
    if (db <= -119.0)
        return QStringLiteral("-∞ dB");
    return QStringLiteral("%1 dB").arg(db, 0, 'f', 1);
}

QString MixerBridge::lufsText(double value, bool valid, const QString &unit)
{
    if (!valid)
        return QStringLiteral("%1 %2").arg(kLoudnessFloor, 0, 'f', 1).arg(unit);
    return QStringLiteral("%1 %2").arg(value, 0, 'f', 1).arg(unit);
}

QString MixerBridge::masterPeakText() const
{
    return dbText(toDb(m_masterPeak));
}

QString MixerBridge::masterRmsText() const
{
    return dbText(toDb(m_masterRms));
}

QString MixerBridge::masterGainText() const
{
    if (m_masterVolumeDb <= -119.0)
        return QStringLiteral("-∞ dB");
    return QStringLiteral("%1 dB").arg(m_masterVolumeDb, 0, 'f', 1);
}

QString MixerBridge::masterIntegratedText() const
{
    return lufsText(m_masterIntegrated, masterIntegratedValid() && !m_loudnessStale,
                    QStringLiteral("LUFS"));
}

QString MixerBridge::masterShortTermText() const
{
    return lufsText(m_masterShortTerm, masterShortTermValid() && !m_loudnessStale,
                    QStringLiteral("LUFS"));
}

QString MixerBridge::masterTruePeakText() const
{
    return lufsText(m_masterTruePeak, masterTruePeakValid() && !m_loudnessStale,
                    QStringLiteral("dBTP"));
}

QString MixerBridge::masterLraText() const
{
    if (!masterLraValid() || m_loudnessStale)
        return QStringLiteral("0.0 LU");
    return QStringLiteral("%1 LU").arg(m_masterLra, 0, 'f', 1);
}

QString MixerBridge::loudnessAgeText() const
{
    if (!loudnessAvailable())
        return QStringLiteral("loudness FFI missing");
    if (m_loudnessAgeMs < 0)
        return QStringLiteral("no reading yet");
    if (m_loudnessAgeMs > kLoudnessStaleMs)
        return QStringLiteral("stale · %1 s old").arg(m_loudnessAgeMs / 1000.0, 0, 'f', 1);
    return QStringLiteral("%1 ms old").arg(m_loudnessAgeMs);
}

QString MixerBridge::loudnessStatus() const
{
    if (!loudnessAvailable())
        return QStringLiteral("loudness: FFI missing");
    if (m_loudnessStale)
        return QStringLiteral("loudness: %1 (dimmed)").arg(loudnessAgeText());
    return QStringLiteral("loudness: %1 Hz · I %2 · TP %3 · LRA %4")
        .arg(m_loudnessHz)
        .arg(masterIntegratedText(), masterTruePeakText(), masterLraText());
}

bool MixerBridge::loudnessLive() const
{
    // A verdict is live only while the one loudness poll is running AND the engine's own reading
    // timestamp is inside kLoudnessStaleMs. Stopping the poll (engine gone, both consumers hidden)
    // is an immediate withdrawal, not a frozen verdict: updateTimers() marks the reading stale and
    // emits loudnessChanged on that transition. This is the status-bar health row's freshness
    // gate; no UI timer is involved.
    return loudnessAvailable() && m_loudnessTimer.isActive() && !m_loudnessStale;
}

// True only when there is a current live integrated reading to judge. A silent window, a stale one
// (older than kLoudnessStaleMs), a stopped poll or a DLL without loudness all read "unknown",
// never "on target".
bool MixerBridge::loudnessMeasured() const
{
    return loudnessLive() && masterIntegratedValid();
}

QString MixerBridge::loudnessTargetLabel() const
{
    switch (m_loudnessTargetPreset) {
    case LoudnessTargetStreaming: return QStringLiteral("Streaming -14");
    case LoudnessTargetBroadcast: return QStringLiteral("Broadcast -23");
    default: return QStringLiteral("Custom %1").arg(m_loudnessTarget);
    }
}

QString MixerBridge::loudnessState() const
{
    if (!loudnessMeasured())
        return QStringLiteral("unknown");
    const double delta = m_masterIntegrated - m_loudnessTarget;
    if (delta < -kOnTargetToleranceLu)
        return QStringLiteral("quiet");
    if (delta > kOnTargetToleranceLu)
        return QStringLiteral("loud");
    return QStringLiteral("onTarget");
}

double MixerBridge::loudnessDelta() const
{
    if (!loudnessMeasured())
        return 0.0;
    return m_masterIntegrated - m_loudnessTarget;
}

QString MixerBridge::loudnessVerdictText() const
{
    const QString state = loudnessState();
    if (state == QStringLiteral("onTarget"))
        return QStringLiteral("On target");
    if (state == QStringLiteral("quiet")) {
        return QStringLiteral("Loudness: %1 too quiet")
            .arg(qAbs(qRound(m_masterIntegrated - m_loudnessTarget)));
    }
    if (state == QStringLiteral("loud")) {
        return QStringLiteral("Loudness: %1 too loud")
            .arg(qAbs(qRound(m_masterIntegrated - m_loudnessTarget)));
    }
    return QStringLiteral("Loudness: no reading yet");
}

QString MixerBridge::loudnessHint() const
{
    const QString state = loudnessState();
    if (state == QStringLiteral("unknown")) {
        return QStringLiteral("Play something for a few seconds and the verdict appears; a "
                              "silent or stale reading is not judged.");
    }
    const bool quiet = state == QStringLiteral("quiet");
    // The normalization sentence belongs to the streaming preset only: broadcasters measure
    // against -23 and a custom target is the operator's own reference, not a platform policy.
    switch (m_loudnessTargetPreset) {
    case LoudnessTargetStreaming:
        if (state == QStringLiteral("onTarget")) {
            return QStringLiteral("On target. Streaming services normalize around -14 LUFS, so "
                                  "this will play back at a familiar level.");
        }
        return quiet
                   ? QStringLiteral("Quieter than -14 LUFS: raise the faders a little. Streaming "
                                    "services normalize around the target, so fixing it here is "
                                    "what viewers hear.")
                   : QStringLiteral("Louder than -14 LUFS: pull the faders down a little. "
                                    "Streaming services normalize around the target, so extra "
                                    "level costs peaks without playing louder.");
    case LoudnessTargetBroadcast:
        if (state == QStringLiteral("onTarget"))
            return QStringLiteral("On target for broadcast: -23 LUFS is the level broadcasters "
                                  "measure against.");
        return quiet ? QStringLiteral("Quieter than the -23 LUFS broadcast target: raise the "
                                      "faders a little.")
                     : QStringLiteral("Louder than the -23 LUFS broadcast target: pull the "
                                      "faders down a little.");
    default:
        if (state == QStringLiteral("onTarget"))
            return QStringLiteral("On target. No change needed.");
        return quiet ? QStringLiteral("Quieter than your %1 LUFS target: raise the faders a "
                                      "little.").arg(m_loudnessTarget)
                     : QStringLiteral("Louder than your %1 LUFS target: pull the faders down a "
                                      "little.").arg(m_loudnessTarget);
    }
}

bool MixerBridge::peaksClipping() const
{
    return loudnessLive() && masterTruePeakValid() && m_masterTruePeak > kPeaksClipDbtp;
}

QString MixerBridge::loudnessDetailsText() const
{
    const bool fresh = loudnessLive();
    const bool integratedOk = masterIntegratedValid() && fresh;
    const bool truePeakOk = masterTruePeakValid() && fresh;
    const bool lraOk = masterLraValid() && fresh;
    QStringList lines;
    lines << (integratedOk
                  ? QStringLiteral("Average loudness: %1 LUFS").arg(m_masterIntegrated, 0, 'f', 1)
                  : QStringLiteral("Average loudness: no reading yet"));
    lines << (truePeakOk
                  ? QStringLiteral("Highest peaks: %1 dBTP").arg(m_masterTruePeak, 0, 'f', 1)
                  : QStringLiteral("Highest peaks: no reading yet"));
    lines << (lraOk
                  ? QStringLiteral("Volume variation: %1 LU").arg(m_masterLra, 0, 'f', 1)
                  : QStringLiteral("Volume variation: no reading yet"));
    return lines.join(QLatin1Char('\n'));
}

namespace {
// Open the loudness target's store: the operator's normal QSettings, or the isolated INI an
// evidence run asks for. A template so the QSettings is opened and destroyed around the callback
// (QSettings is not copyable/movable).
template <typename Fn> void withLoudnessSettings(const QString &path, Fn &&fn)
{
    if (path.isEmpty()) {
        QSettings settings;
        fn(settings);
    } else {
        QSettings settings(path, QSettings::IniFormat);
        fn(settings);
    }
}
} // namespace

void MixerBridge::loadLoudnessTarget()
{
    // The shell's normal store (main.cpp sets the organization/application names before this
    // bridge is built). Evidence runs can point this at an isolated INI with setStoragePath, so a
    // verify run never changes the operator's target. QSettings is read once; the target is a
    // preference, not a measurement.
    withLoudnessSettings(m_loudnessSettingsPath, [this](QSettings &settings) {
        m_loudnessTargetPreset = std::clamp(
            settings.value(QStringLiteral("mixer/loudnessTargetPreset"),
                           static_cast<int>(LoudnessTargetStreaming))
                .toInt(),
            static_cast<int>(LoudnessTargetStreaming), static_cast<int>(LoudnessTargetCustom));
        m_loudnessTarget = std::clamp(
            settings.value(QStringLiteral("mixer/loudnessTarget"), kStreamingTargetLufs).toInt(),
            kMinLoudnessTargetLufs, kMaxLoudnessTargetLufs);
        if (m_loudnessTargetPreset == LoudnessTargetStreaming)
            m_loudnessTarget = kStreamingTargetLufs;
        else if (m_loudnessTargetPreset == LoudnessTargetBroadcast)
            m_loudnessTarget = kBroadcastTargetLufs;
    });
}

void MixerBridge::saveLoudnessTarget()
{
    withLoudnessSettings(m_loudnessSettingsPath, [this](QSettings &settings) {
        settings.setValue(QStringLiteral("mixer/loudnessTarget"), m_loudnessTarget);
        settings.setValue(QStringLiteral("mixer/loudnessTargetPreset"), m_loudnessTargetPreset);
    });
}

void MixerBridge::setStoragePath(const QString &path)
{
    m_loudnessSettingsPath = path;
    loadLoudnessTarget();
    emit loudnessTargetChanged();
}

void MixerBridge::setLoudnessTarget(int lufs)
{
    lufs = std::clamp(lufs, kMinLoudnessTargetLufs, kMaxLoudnessTargetLufs);
    // A typed target is by definition the Custom preset; the label must not claim Streaming
    // or Broadcast after the number has moved away from the preset value.
    if (m_loudnessTarget == lufs && m_loudnessTargetPreset == LoudnessTargetCustom)
        return;
    m_loudnessTarget = lufs;
    m_loudnessTargetPreset = LoudnessTargetCustom;
    saveLoudnessTarget();
    emit loudnessTargetChanged();
    // The verdict/state/hint properties notify on loudnessChanged, so a target change has to
    // wake the same bindings.
    emit loudnessChanged();
}

void MixerBridge::setLoudnessTargetPreset(int preset)
{
    preset = std::clamp(preset, static_cast<int>(LoudnessTargetStreaming),
                        static_cast<int>(LoudnessTargetCustom));
    int target = m_loudnessTarget;
    if (preset == LoudnessTargetStreaming)
        target = kStreamingTargetLufs;
    else if (preset == LoudnessTargetBroadcast)
        target = kBroadcastTargetLufs;
    if (m_loudnessTargetPreset == preset && m_loudnessTarget == target)
        return;
    m_loudnessTargetPreset = preset;
    m_loudnessTarget = target;
    saveLoudnessTarget();
    emit loudnessTargetChanged();
    emit loudnessChanged();
}

void MixerBridge::cycleLoudnessTargetPreset()
{
    setLoudnessTargetPreset((m_loudnessTargetPreset + 1) % 3);
}

bool MixerBridge::anySolo() const
{
    for (const Row &row : m_rows) {
        if (row.solo)
            return true;
    }
    return false;
}

QString MixerBridge::soloStatus() const
{
    if (!soloFfiAvailable())
        return QStringLiteral("solo: entry point missing");
    int count = 0;
    for (const Row &row : m_rows) {
        if (row.solo)
            ++count;
    }
    if (count == 0)
        return QStringLiteral("no solo · every unmuted channel is audible");
    return QStringLiteral("solo: %1 channel%2 · every other channel is silent "
                          "(mute still wins)")
        .arg(count)
        .arg(count == 1 ? QString() : QStringLiteral("s"));
}

QString MixerBridge::devicePendingText() const
{
    return m_devicePendingText;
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
        status = QStringLiteral("mixer: %1 ch · %2 Hz meters · %3 Hz loudness")
                     .arg(m_rows.size())
                     .arg(m_meterHz)
                     .arg(m_loudnessHz);
    if (status != m_statusText) {
        m_statusText = status;
        emit statusChanged();
    }
}

void MixerBridge::setDockVisible(bool visible)
{
    if (m_dockVisible == visible)
        return;
    m_dockVisible = visible;
    updateTimers();
    qInfo().noquote() << "[mixer] dock" << (visible ? "visible" : "hidden")
                      << "| sampling" << (visible ? "on" : "off")
                      << "| loudness poll" << (m_loudnessTimer.isActive() ? "on" : "off")
                      << "| health row demand" << (m_healthRowDemand ? "on" : "off");
}

void MixerBridge::setHealthRowVisible(bool visible)
{
    if (m_healthRowVisible == visible)
        return;
    const bool wasPolling = m_loudnessTimer.isActive();
    m_healthRowVisible = visible;
    updateTimers();
    // When the row becomes the poll's only consumer, read once immediately: the reading the timer
    // stopped with can be minutes old, and the row's first paint must not show it as a verdict.
    // This is the same poll function and the same FFI entry points, called on a transition - the
    // steady-state rate stays 4 Hz.
    if (visible && !wasPolling && m_loudnessTimer.isActive())
        pollLoudness();
    qInfo().noquote() << "[mixer] health row" << (visible ? "visible" : "hidden")
                      << "| demand" << (m_healthRowDemand ? "on" : "off")
                      << "| loudness poll" << (m_loudnessTimer.isActive() ? "on" : "off")
                      << "| dock" << (m_dockVisible ? "visible" : "hidden");
}

bool MixerBridge::meterPollWanted(bool engineReady, bool dockVisible)
{
    // Meters, faders and the 2 Hz state have exactly one consumer: the Mixer dock.
    return engineReady && dockVisible;
}

bool MixerBridge::loudnessPollWanted(bool engineReady, bool loudnessFfi, bool dockVisible,
                                     bool healthRowVisible)
{
    // One poll, two consumers: either visible surface is enough, but only with a ready engine and
    // the loudness export. The meter/state predicate is deliberately NOT part of this one.
    return engineReady && loudnessFfi && (dockVisible || healthRowVisible);
}

void MixerBridge::refreshHealthRowDemand()
{
    // Exactly the loudness timer's own predicate with the row as the visible surface, so the
    // reported demand cannot claim more than the poll is actually doing.
    const bool ready = m_engine != nullptr && m_engine->ready() && available();
    const bool demand = m_healthRowVisible && ready && loudnessAvailable();
    if (demand == m_healthRowDemand)
        return;
    m_healthRowDemand = demand;
    emit healthRowDemandChanged();
}

/// Starts or stops the mixer polls from the two gates that matter: the engine is ready and a
/// consumer is actually on screen. The 30 Hz snapshot and the 2 Hz state are dock-only; the
/// loudness poll is shared by the dock and the status-bar health row (same 4 Hz cadence).
void MixerBridge::updateTimers()
{
    const bool ready = m_engine != nullptr && m_engine->ready() && available();

    if (meterPollWanted(ready, m_dockVisible)) {
        updateMeterInterval();
        if (!m_meterTimer.isActive())
            m_meterTimer.start();
        if (!m_stateTimer.isActive())
            m_stateTimer.start();
    } else {
        m_meterTimer.stop();
        m_stateTimer.stop();
    }

    const bool loudnessWanted =
        loudnessPollWanted(ready, loudnessAvailable(), m_dockVisible, m_healthRowVisible);
    const bool wasPolling = m_loudnessTimer.isActive();
    bool liveChanged = false;
    if (loudnessWanted) {
        if (!wasPolling)
            m_loudnessTimer.start();
    } else {
        m_loudnessTimer.stop();
        // Withdraw the last verdict the moment its poll stops being demanded (engine stopped,
        // both consumers hidden). A frozen "on target" is worse than "no reading yet".
        if (!m_loudnessStale || m_loudnessAgeMs != -1) {
            m_loudnessStale = true;
            m_loudnessAgeMs = -1;
            liveChanged = true;
        }
    }
    liveChanged = liveChanged || (wasPolling != m_loudnessTimer.isActive());
    refreshHealthRowDemand();
    if (liveChanged)
        emit loudnessChanged();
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

void MixerBridge::setDevicePending(bool pending, const QString &text)
{
    m_devicePending = pending;
    m_devicePendingText = pending ? text : QString();
    emit deviceChanged();
}

void MixerBridge::onEngineEpochChanged()
{
    m_devicesRequested = false;
    m_selectedDevicesText.clear();
    m_selectedDevicesJson = QStringLiteral("{}");
    m_selectedDesktopDevice.clear();
    m_selectedMicDevice.clear();
    m_devicesStatus = QStringLiteral("devices not loaded");
    m_outputDevices.clear();
    m_inputDevices.clear();
    m_devicePending = false;
    m_devicePendingText.clear();
    m_deviceResultText.clear();
    m_deviceError.clear();
    m_volumeOverride.clear();
    m_pendingVolumes.clear();
    m_pendingMasterVolume = 1.0f;
    m_masterVolumeOverride = false;
    m_masterVolumeDb = 0.0;
    if (!m_rows.isEmpty()) {
        beginResetModel();
        m_rows.clear();
        m_strips.clear();
        endResetModel();
        emit countChanged();
    }
    setMasterLevels(FerrousAudioLevels{});
    clearLoudness();
    clearLimiter();
    if (m_masterMonitorMode != 0) {
        m_masterMonitorMode = 0;
        emit masterMonitorChanged();
    }
    emit devicesChanged();
    emit deviceChanged();
    emit soloChanged();
    emit masterVolumeChanged();
    emit stateChanged();
}

void MixerBridge::onEngineStatusChanged()
{
    if (m_engine == nullptr)
        return;

    const quint64 epoch = m_engine->engineEpoch();
    if (epoch != m_engineEpoch) {
        m_engineEpoch = epoch;
        onEngineEpochChanged();
    }

    if (m_engine->ready() && available() && !m_devicesRequested) {
        m_devicesRequested = true;
        refreshDevices();
    }
    // The master monitor and limiter exports are resolved from the DLL the engine loaded; retried
    // until the path is known (the engine load is asynchronous).
    if (available())
        resolveAudioExtras();
    updateTimers();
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
    // The snapshot has no solo flag, so keep the last value the 2 Hz state poll
    // published for each id while the channel list is rebuilt.
    QHash<QString, bool> previousSolo;
    previousSolo.reserve(m_rows.size());
    for (const Row &row : m_rows)
        previousSolo.insert(row.id, row.solo);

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
        row.solo = previousSolo.value(row.id, false);
        m_rows.append(row);
    }
    endResetModel();
    emit countChanged();
    emit soloChanged();
    updateStatus();
    // Fetch solo/buffered_ms/master_volume for the new list immediately instead
    // of waiting up to 500 ms for the next state tick.
    pollState();
}

int MixerBridge::trackIndexForRow(int row) const
{
    if (row < 0 || row >= m_rows.size())
        return -1;
    const quint32 mask = m_rows.at(row).tracks;
    if (mask == 0)
        return -1;
    for (int bit = 0; bit < 6; ++bit) {
        if (mask & (1u << bit))
            return bit;
    }
    return -1;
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
    // The limiter readout is non-destructive, so it shares the meter timer: one extra struct read
    // per tick, no meter signal consumed.
    if (limiterAvailable() && m_engine->running()) {
        FerrousAudioMasterLimiter reading{};
        reading.struct_size = static_cast<quint32>(sizeof(FerrousAudioMasterLimiter));
        if (m_masterLimiter(m_engine->audioHandle(), &reading) == FERROUS_OK)
            applyLimiterReading(reading);
    }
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

void MixerBridge::setMasterVolumeFromState(double linear)
{
    if (m_masterVolumeOverride)
        return;
    const double db = toDb(linear);
    if (std::abs(db - m_masterVolumeDb) < 0.01)
        return;
    m_masterVolumeDb = db;
    emit masterVolumeChanged();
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
    const QJsonObject devices = object.value(QStringLiteral("selected_devices")).toObject();

    m_selectedDevicesJson =
        QString::fromUtf8(QJsonDocument(devices).toJson(QJsonDocument::Compact));
    const auto deviceLabel = [&devices](const QString &key) {
        const QJsonValue value = devices.value(key);
        if (value.isUndefined())
            return QString();
        if (value.isNull() || !value.isString() || value.toString().isEmpty())
            return QStringLiteral("system default");
        return value.toString();
    };
    const QString desktop = devices.contains(QStringLiteral("desktop"))
                                ? deviceLabel(QStringLiteral("desktop")) : QString();
    const QString mic = devices.contains(QStringLiteral("mic"))
                            ? deviceLabel(QStringLiteral("mic")) : QString();

    QStringList selected;
    if (!desktop.isEmpty())
        selected << QStringLiteral("desktop: ") + desktop;
    if (!mic.isEmpty())
        selected << QStringLiteral("mic: ") + mic;
    if (devices.contains(QStringLiteral("monitor")))
        selected << QStringLiteral("monitor: ") + deviceLabel(QStringLiteral("monitor"));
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
    if (desktop != m_selectedDesktopDevice) {
        m_selectedDesktopDevice = desktop;
        stateChangedNow = true;
    }
    if (mic != m_selectedMicDevice) {
        m_selectedMicDevice = mic;
        stateChangedNow = true;
    }

    setMasterVolumeFromState(
        object.value(QStringLiteral("master_volume")).toDouble(1.0));

    // Post-mix master mute. Read like the fader: the engine is the source of
    // truth, and a runtime toggle is echoed back on the next state tick.
    const bool mutedNow = object.value(QStringLiteral("master_muted")).toBool(false);
    if (mutedNow != m_masterMuted) {
        m_masterMuted = mutedNow;
        emit masterMuteChanged();
    }

    // Master monitor: 0 off, 1 monitor only, 2 monitor and output. Missing on a DLL
    // that predates it, which leaves the ◉ key hidden rather than dead.
    const QJsonValue monitorValue = object.value(QStringLiteral("master_monitor"));
    m_masterMonitorInJson = monitorValue.isDouble();
    setMasterMonitorFromState(monitorValue.isDouble() ? monitorValue.toInt(0) : 0);

    // The limiter's own block repeats the same numbers the meter-rate read returns; used only when
    // ferrous_audio_master_limiter is missing (an older DLL) so the threshold is still real.
    const QJsonValue limiterValue = object.value(QStringLiteral("master_limiter"));
    if (!limiterAvailable() && limiterValue.isObject()) {
        const QJsonObject limiter = limiterValue.toObject();
        if (limiter.contains(QStringLiteral("threshold_db"))) {
            FerrousAudioMasterLimiter reading{};
            reading.enabled = limiter.value(QStringLiteral("enabled")).toBool(true) ? 1 : 0;
            reading.threshold_db =
                static_cast<float>(limiter.value(QStringLiteral("threshold_db")).toDouble(-0.8));
            reading.reduction_db =
                static_cast<float>(limiter.value(QStringLiteral("reduction_db")).toDouble(0.0));
            applyLimiterReading(reading);
        }
    }

    bool soloChangedNow = false;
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
        const bool solo = channel.value(QStringLiteral("solo")).toBool(false);
        if (m_rows.at(row).solo != solo) {
            m_rows[row].solo = solo;
            soloChangedNow = true;
            const QModelIndex modelIndex = index(row, 0);
            emit dataChanged(modelIndex, modelIndex, { SoloRole });
        }
    }

    if (soloChangedNow) {
        // `silencedBySolo` depends on the global predicate, so every strip that
        // is not soloed changes appearance on any solo transition.
        if (!m_rows.isEmpty()) {
            emit dataChanged(index(0, 0), index(static_cast<int>(m_rows.size()) - 1, 0),
                             { SilencedBySoloRole });
        }
        emit soloChanged();
    }

    if (stateChangedNow)
        emit stateChanged();
}

void MixerBridge::pollLoudness()
{
    if (m_engine == nullptr || !available() || !loudnessAvailable()) {
        m_loudnessTimer.stop();
        if (!m_loudnessStale || m_loudnessAgeMs != -1) {
            m_loudnessStale = true;
            m_loudnessAgeMs = -1;
            emit loudnessChanged();
        }
        refreshHealthRowDemand();
        return;
    }

    quint64 clockMs = 0;
    const qint32 clockCode = m_engine->audioLoudnessClockMs(&clockMs);
    if (clockCode != FERROUS_OK) {
        if (clockCode != FERROUS_E_BUSY && clockCode != FERROUS_E_AGAIN
            && clockCode != FERROUS_E_NOT_RUNNING) {
            setLastError(QStringLiteral("audio_loudness_clock_ms: %1 - %2")
                             .arg(EngineBridge::codeName(clockCode), m_engine->ffiError()));
        }
        return;
    }

    // One read per track (<= 6), then map each strip to the lowest track it is
    // mixed into. Non-destructive: no meter signal is consumed here.
    QHash<int, FerrousAudioLoudness> tracks;
    const int trackLimit = std::clamp(m_trackCount, 0, 6);
    for (int track = 0; track < trackLimit; ++track) {
        FerrousAudioLoudness reading{};
        const qint32 code = m_engine->audioLoudness(static_cast<quint32>(track), &reading);
        if (code != FERROUS_OK) {
            if (code != FERROUS_E_BUSY && code != FERROUS_E_AGAIN
                && code != FERROUS_E_NOT_RUNNING) {
                setLastError(QStringLiteral("audio_loudness(%1): %2 - %3")
                                 .arg(track)
                                 .arg(EngineBridge::codeName(code), m_engine->ffiError()));
            }
            continue;
        }
        tracks.insert(track, reading);
    }

    for (int i = 0; i < m_rows.size(); ++i) {
        const int track = trackIndexForRow(i);
        const auto it = track < 0 ? tracks.constEnd() : tracks.constFind(track);
        if (it == tracks.constEnd()) {
            if (m_rows.at(i).integratedValid
                || m_rows.at(i).integrated > kLoudnessFloor) {
                m_rows[i].integrated = kLoudnessFloor;
                m_rows[i].integratedValid = false;
                const QModelIndex modelIndex = index(i, 0);
                emit dataChanged(modelIndex, modelIndex,
                                 { IntegratedRole, IntegratedValidRole, IntegratedTextRole });
            }
            continue;
        }
        const FerrousAudioLoudness &reading = it.value();
        const qint64 age = reading.updated_ms == 0
                               ? -1
                               : (clockMs > reading.updated_ms
                                      ? static_cast<qint64>(clockMs - reading.updated_ms)
                                      : 0);
        const bool fresh = age >= 0 && age <= kLoudnessStaleMs;
        const bool valid = (reading.valid & 1u) != 0 && fresh;
        const double integrated = valid ? reading.integrated_lufs : kLoudnessFloor;
        if (m_rows.at(i).integratedValid != valid
            || std::abs(m_rows.at(i).integrated - integrated) > 0.05) {
            m_rows[i].integrated = integrated;
            m_rows[i].integratedValid = valid;
            const QModelIndex modelIndex = index(i, 0);
            emit dataChanged(modelIndex, modelIndex,
                             { IntegratedRole, IntegratedValidRole, IntegratedTextRole });
        }
    }

    FerrousAudioLoudness master{};
    const qint32 masterCode = m_engine->audioMasterLoudness(&master);
    if (masterCode == FERROUS_OK) {
        const qint64 age = master.updated_ms == 0
                               ? -1
                               : (clockMs > master.updated_ms
                                      ? static_cast<qint64>(clockMs - master.updated_ms)
                                      : 0);
        const bool stale = age < 0 || age > kLoudnessStaleMs;
        const double integrated = (master.valid & 1u) ? master.integrated_lufs
                                                      : kLoudnessFloor;
        const double shortTerm = (master.valid & 2u) ? master.short_term_lufs
                                                     : kLoudnessFloor;
        const double truePeak = (master.valid & 4u) ? master.true_peak_dbtp
                                                    : kLoudnessFloor;
        const double lra = (master.valid & 8u) ? master.lra_lu : 0.0;
        const bool changed = m_masterLoudness.valid != master.valid
                             || m_loudnessStale != stale || m_loudnessAgeMs != age
                             || std::abs(m_masterIntegrated - integrated) > 0.05
                             || std::abs(m_masterShortTerm - shortTerm) > 0.05
                             || std::abs(m_masterTruePeak - truePeak) > 0.05
                             || std::abs(m_masterLra - lra) > 0.05;
        m_masterLoudness = master;
        m_masterIntegrated = integrated;
        m_masterShortTerm = shortTerm;
        m_masterTruePeak = truePeak;
        m_masterLra = lra;
        m_loudnessStale = stale;
        m_loudnessAgeMs = age;
        if (changed)
            emit loudnessChanged();
    } else if (masterCode != FERROUS_E_BUSY && masterCode != FERROUS_E_AGAIN
               && masterCode != FERROUS_E_NOT_RUNNING) {
        setLastError(QStringLiteral("audio_master_loudness: %1 - %2")
                         .arg(EngineBridge::codeName(masterCode), m_engine->ffiError()));
    }
}

void MixerBridge::clearLoudness()
{
    m_masterLoudness = FerrousAudioLoudness{};
    m_masterIntegrated = kLoudnessFloor;
    m_masterShortTerm = kLoudnessFloor;
    m_masterTruePeak = kLoudnessFloor;
    m_masterLra = 0.0;
    m_loudnessStale = true;
    m_loudnessAgeMs = -1;
    for (int i = 0; i < m_rows.size(); ++i) {
        m_rows[i].integrated = kLoudnessFloor;
        m_rows[i].integratedValid = false;
    }
    if (!m_rows.isEmpty())
        emit dataChanged(index(0, 0), index(static_cast<int>(m_rows.size()) - 1, 0),
                         { IntegratedRole, IntegratedValidRole, IntegratedTextRole });
    emit loudnessChanged();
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

void MixerBridge::setDevice(const QString &target, const QString &label)
{
    quint8 kind = 0;
    QString targetName;
    if (target == QLatin1String("desktop")) {
        kind = FERROUS_AUDIO_DEVICE_OUTPUT;
        targetName = QStringLiteral("desktop audio");
    } else if (target == QLatin1String("mic")) {
        kind = FERROUS_AUDIO_DEVICE_INPUT;
        targetName = QStringLiteral("microphone");
    } else {
        m_deviceError = QStringLiteral("unknown device target '%1'").arg(target);
        emit deviceChanged();
        return;
    }

    if (!deviceFfiAvailable()) {
        m_deviceError = QStringLiteral("the audio device entry point is missing");
        m_deviceResultText = QStringLiteral("not switched: %1").arg(m_deviceError);
        emit deviceChanged();
        return;
    }
    if (m_devicePending) {
        // One switch at a time: a second open would race the first in the driver.
        m_deviceResultText = QStringLiteral("a device switch is already in progress");
        emit deviceChanged();
        return;
    }
    if (m_engine == nullptr || !m_engine->ready()) {
        m_deviceError = QStringLiteral("the engine is not running");
        m_deviceResultText = QStringLiteral("not switched: %1").arg(m_deviceError);
        emit deviceChanged();
        return;
    }

    m_deviceError.clear();
    m_deviceResultText.clear();
    const QString shown = label.isEmpty() ? QStringLiteral("system default") : label;
    setDevicePending(true, QStringLiteral("switching %1 to %2…").arg(targetName, shown));
    qInfo().noquote() << "[mixer] switching" << targetName << "to" << shown
                      << "(worker thread)";
    m_engine->requestAudioDeviceSwitch(kind, label);
}

void MixerBridge::onAudioDeviceSwitchFinished(quint8 kind, const QString &id, bool ok,
                                              qint32 code, const QString &message)
{
    const QString targetName = kind == FERROUS_AUDIO_DEVICE_OUTPUT
                                   ? QStringLiteral("desktop audio")
                                   : QStringLiteral("microphone");
    const QString shown = id.isEmpty() ? QStringLiteral("system default") : id;
    m_devicePending = false;
    m_devicePendingText.clear();

    if (ok) {
        m_deviceError.clear();
        m_deviceResultText = QStringLiteral("switched %1 to %2; reading selected_devices…")
                                 .arg(targetName, shown);
        qInfo().noquote() << "[mixer] device switch ok:" << targetName << shown;
        // Refresh the live selection immediately instead of waiting for the
        // next 2 Hz state tick. On success selected_devices may show null.
        pollState();
    } else {
        m_deviceError = message.isEmpty() ? EngineBridge::codeName(code) : message;
        const QString kept = kind == FERROUS_AUDIO_DEVICE_OUTPUT
                                 ? (m_selectedDesktopDevice.isEmpty()
                                        ? QStringLiteral("the previous device")
                                        : m_selectedDesktopDevice)
                                 : (m_selectedMicDevice.isEmpty()
                                        ? QStringLiteral("the previous device")
                                        : m_selectedMicDevice);
        m_deviceResultText = QStringLiteral("kept %1: %2").arg(kept, m_deviceError);
        qWarning().noquote() << "[mixer] device switch failed:" << targetName << shown
                             << "| kept previous |" << m_deviceError;
    }
    emit deviceChanged();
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

bool MixerBridge::channelSolo(const QString &id) const
{
    const int row = indexOfId(id);
    return row >= 0 && m_rows.at(row).solo;
}

bool MixerBridge::silencedBySolo(const QString &id) const
{
    const int row = indexOfId(id);
    if (row < 0)
        return false;
    return anySolo() && !m_rows.at(row).solo;
}

QString MixerBridge::selectedDevicesJson() const
{
    return m_selectedDevicesJson;
}

QString MixerBridge::channelReport() const
{
    QJsonArray array;
    for (int i = 0; i < m_rows.size(); ++i) {
        const Row &row = m_rows.at(i);
        QJsonObject object{
            { "id", row.id },
            { "name", row.name },
            { "kind", kindLabel(row.kind) },
            { "volumeDb", row.volumeDb },
            { "muted", row.muted },
            { "solo", row.solo },
            { "silencedBySolo", anySolo() && !row.solo },
            { "active", row.active },
            { "monitor", row.monitor },
            { "tracks", static_cast<int>(row.tracks) },
            { "delayMs", static_cast<int>(row.delayMs) },
            { "peak", row.peak },
            { "rms", row.rms },
            { "held", row.held },
            { "loudnessTrack", trackIndexForRow(i) + 1 },
            { "integrated", row.integrated },
            { "integratedValid", row.integratedValid },
        };
        array.append(object);
    }
    return QString::fromUtf8(QJsonDocument(array).toJson(QJsonDocument::Compact));
}

QString MixerBridge::loudnessReport()
{
    QJsonObject master{
        { "valid", static_cast<int>(m_masterLoudness.valid) },
        { "integrated", m_masterIntegrated },
        { "shortTerm", m_masterShortTerm },
        { "truePeak", m_masterTruePeak },
        { "lra", m_masterLra },
        { "integratedValid", masterIntegratedValid() },
        { "shortTermValid", masterShortTermValid() },
        { "truePeakValid", masterTruePeakValid() },
        { "lraValid", masterLraValid() },
        { "stale", m_loudnessStale },
        { "ageMs", m_loudnessAgeMs },
        { "intersampleFloor", kLoudnessFloor },
    };
    QJsonArray strips;
    for (int i = 0; i < m_rows.size(); ++i) {
        strips.append(QJsonObject{
            { "id", m_rows.at(i).id },
            { "track", trackIndexForRow(i) + 1 },
            { "integrated", m_rows.at(i).integrated },
            { "valid", m_rows.at(i).integratedValid },
        });
    }
    const QJsonObject root{
        { "available", loudnessAvailable() },
        { "hz", m_loudnessHz },
        { "target", m_loudnessTarget },
        { "targetPreset", m_loudnessTargetPreset },
        { "targetLabel", loudnessTargetLabel() },
        { "state", loudnessState() },
        { "deltaLu", loudnessDelta() },
        { "verdict", loudnessVerdictText() },
        { "peaksClipping", peaksClipping() },
        // The status-bar health row's shared poll and its freshness gate.
        { "live", loudnessLive() },
        { "healthRowDemand", m_healthRowDemand },
        { "master", master },
        { "strips", strips },
    };
    return QString::fromUtf8(QJsonDocument(root).toJson(QJsonDocument::Compact));
}

QString MixerBridge::healthRowReport() const
{
    // Unit-style check for the demand policy: 16 combinations of (engine ready, loudness FFI,
    // dock visible, health row visible). The loudness poll must be the OR of the two surfaces
    // behind the readiness gates; the meter/state poll must never be started by the row alone.
    bool gateOk = true;
    for (int mask = 0; mask < 16; ++mask) {
        const bool ready = (mask & 1) != 0;
        const bool ffi = (mask & 2) != 0;
        const bool dock = (mask & 4) != 0;
        const bool row = (mask & 8) != 0;
        const bool meters = meterPollWanted(ready, dock);
        const bool loudness = loudnessPollWanted(ready, ffi, dock, row);
        const bool meterOk = (meters == (ready && dock)) && (!meters || dock);
        const bool loudnessOk = (loudness == (ready && ffi && (dock || row)))
                                && (!loudness || ready) && (!loudness || ffi);
        gateOk = gateOk && meterOk && loudnessOk;
    }
    const QJsonObject root{
        { "dockVisible", m_dockVisible },
        { "healthRowVisible", m_healthRowVisible },
        { "healthRowDemand", m_healthRowDemand },
        { "loudnessFfi", loudnessAvailable() },
        { "loudnessPollActive", m_loudnessTimer.isActive() },
        { "loudnessHz", m_loudnessHz },
        { "freshMs", static_cast<double>(kLoudnessStaleMs) },
        { "ageMs", m_loudnessAgeMs },
        { "stale", m_loudnessStale },
        { "live", loudnessLive() },
        { "gateSelfCheck", gateOk ? QStringLiteral("PASS") : QStringLiteral("FAIL") },
    };
    return QString::fromUtf8(QJsonDocument(root).toJson(QJsonDocument::Compact));
}

void MixerBridge::setVolumeDb(const QString &id, double db)
{
    const int row = indexOfId(id);
    if (row < 0 || m_engine == nullptr)
        return;
    db = std::clamp(db, kMinDb, kMaxDb);
    m_rows[row].volumeDb = db;
    m_volumeOverride.insert(id);
    m_pendingVolumes[id] = static_cast<float>(toLinear(db));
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
        m_masterVolumeOverride = false;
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

    if (m_masterVolumeOverride) {
        const float volume = m_pendingMasterVolume;
        m_masterVolumeOverride = false;
        const qint32 code = m_engine->audioSetMasterVolume(volume);
        if (code != FERROUS_OK) {
            setLastError(QStringLiteral("audio_set_master_volume: %1 - %2")
                             .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        }
    }
}

void MixerBridge::setMasterVolumeDb(double db)
{
    if (m_engine == nullptr)
        return;
    db = std::clamp(db, kMinDb, kMaxDb);
    m_masterVolumeDb = db;
    m_masterVolumeOverride = true;
    m_pendingMasterVolume = static_cast<float>(toLinear(db));
    emit masterVolumeChanged();
    if (!m_flushTimer.isActive())
        m_flushTimer.start();
}

void MixerBridge::commitMasterVolume()
{
    if (!m_masterVolumeOverride)
        return;
    flushVolumes();
}

void MixerBridge::setMasterMuted(bool muted)
{
    if (m_engine == nullptr || !m_engine->audioMasterMuteFfiAvailable())
        return;
    const qint32 code = m_engine->audioSetMasterMute(muted);
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_set_master_mute: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    // Optimistic: the next state tick confirms it. The fader is untouched.
    if (m_masterMuted != muted) {
        m_masterMuted = muted;
        emit masterMuteChanged();
    }
}

void MixerBridge::setMasterMonitorMode(int mode)
{
    if (mode < 0 || mode > 2)
        return;
    if (m_engine == nullptr || !masterMonitorAvailable()) {
        setLastError(QStringLiteral("audio_set_master_monitor: entry point missing"));
        return;
    }
    FerrousEngine *handle = m_engine->audioHandle();
    if (handle == nullptr) {
        setLastError(QStringLiteral("audio_set_master_monitor: the engine is not running"));
        return;
    }
    const qint32 code = m_setMasterMonitor(handle, static_cast<quint8>(mode));
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_set_master_monitor: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    // Optimistic: the next 2 Hz state tick confirms it, exactly like the master mute.
    setMasterMonitorFromState(mode);
    qInfo().noquote() << "[mixer] master monitor:" << masterMonitorLabel();
    updateStatus();
}

void MixerBridge::cycleMasterMonitor()
{
    if (!masterMonitorAvailable())
        return;
    setMasterMonitorMode((m_masterMonitorMode + 1) % 3);
}

int MixerBridge::engineMasterMonitorMode()
{
    if (m_engine == nullptr)
        return -1;
    QString json;
    if (m_engine->audioStateJson(&json) != FERROUS_OK)
        return -1;
    const QJsonObject object = QJsonDocument::fromJson(json.toUtf8()).object();
    const QJsonValue value = object.value(QStringLiteral("master_monitor"));
    return value.isDouble() ? value.toInt(0) : -1;
}

QString MixerBridge::limiterReport()
{
    const QJsonObject root{
        { "available", limiterAvailable() },
        { "enabled", m_limiterEnabled },
        { "thresholdDb", m_limiterThresholdDb },
        { "reductionDb", m_limiterReductionDb },
        { "fraction", limiterReductionFraction() },
        { "masterMonitorAvailable", masterMonitorAvailable() },
        { "masterMonitorMode", m_masterMonitorMode },
        { "masterMonitorLabel", masterMonitorLabel() },
        { "masterMonitorInJson", m_masterMonitorInJson },
    };
    return QString::fromUtf8(QJsonDocument(root).toJson(QJsonDocument::Compact));
}

void MixerBridge::resetLoudness()
{
    if (m_engine == nullptr || !loudnessAvailable())
        return;
    const qint32 code = m_engine->audioLoudnessReset();
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_loudness_reset: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    clearLoudness();
    qInfo() << "[mixer] loudness windows reset";
    updateStatus();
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

void MixerBridge::setSolo(const QString &id, bool solo)
{
    const int row = indexOfId(id);
    if (row < 0 || m_engine == nullptr)
        return;
    if (!soloFfiAvailable()) {
        setLastError(QStringLiteral("audio_set_solo: entry point missing"));
        return;
    }
    const qint32 code = m_engine->audioSetSolo(id, solo);
    if (code != FERROUS_OK) {
        setLastError(QStringLiteral("audio_set_solo(%1): %2 - %3")
                         .arg(id, EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }
    m_rows[row].solo = solo;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, { SoloRole });
    if (!m_rows.isEmpty()) {
        emit dataChanged(index(0, 0), index(static_cast<int>(m_rows.size()) - 1, 0),
                         { SilencedBySoloRole });
    }
    emit soloChanged();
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

bool MixerBridge::engineSolo(const QString &id)
{
    if (m_engine == nullptr)
        return false;
    QString json;
    if (m_engine->audioStateJson(&json) != FERROUS_OK)
        return false;
    const QJsonObject object = QJsonDocument::fromJson(json.toUtf8()).object();
    for (const auto &value : object.value(QStringLiteral("channels")).toArray()) {
        const QJsonObject channel = value.toObject();
        if (channel.value(QStringLiteral("id")).toString() == id)
            return channel.value(QStringLiteral("solo")).toBool(false);
    }
    return false;
}

double MixerBridge::engineMasterVolumeDb()
{
    if (m_engine == nullptr)
        return -120.0;
    QString json;
    if (m_engine->audioStateJson(&json) != FERROUS_OK)
        return -120.0;
    const QJsonObject object = QJsonDocument::fromJson(json.toUtf8()).object();
    return toDb(object.value(QStringLiteral("master_volume")).toDouble(1.0));
}
