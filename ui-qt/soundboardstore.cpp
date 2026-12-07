#include "soundboardstore.h"

#include "enginebridge.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QSaveFile>
#include <QStandardPaths>

#include <cstring>
#include <cmath>

namespace {

constexpr const char *kSchema = "ferrous.soundboard-pads";
constexpr int kSchemaVersion = 1;

// One poll of ferrous_soundboard_playing_json while something is playing. 4 Hz is enough for a
// pad lamp and keeps the idle board at zero calls (the timer stops when the list empties).
constexpr int kPlayingPollMs = 250;
// A play the poll has not confirmed yet still lights its pad for this long, so the indicator does
// not blink while the decoder starts. After that the engine's list is the truth.
constexpr qint64 kPendingGraceMs = 2000;

// The panel's model roles. Keeping this list explicit means a future settings
// schema can add fields deliberately instead of persisting QML junk.
const char *const kRoles[] = {
    "padId",  "label",    "soundName", "soundSlot", "hotkey",
    "color",  "holdMode", "retrigger", "volume",    "playing",
};

QJsonObject normalizePad(const QVariantMap &pad)
{
    QJsonObject object;
    for (const char *role : kRoles) {
        const QVariant value = pad.value(QString::fromLatin1(role));
        if (!value.isValid())
            continue;
        if (role == QLatin1String("playing"))
            object.insert(QString::fromLatin1(role), value.toBool());
        else if (role == QLatin1String("volume"))
            object.insert(QString::fromLatin1(role), value.toDouble());
        else
            object.insert(QString::fromLatin1(role), value.toString());
    }
    return object;
}

// The ABI strings are fixed char arrays; copy at most capacity - 1 bytes and NUL-terminate.
void copyInto(char *destination, int capacity, const QByteArray &bytes)
{
    if (destination == nullptr || capacity <= 0)
        return;
    const int length = qMin(static_cast<int>(bytes.size()), capacity - 1);
    if (length > 0)
        std::memcpy(destination, bytes.constData(), static_cast<size_t>(length));
    destination[length] = '\0';
}

quint8 abiModeFor(const QString &holdMode)
{
    // The panel's holdMode is the gesture; the engine enum is what the clip does.
    //   momentary -> Hold (plays while the gesture is down, release stops it)
    //   toggle    -> Loop (press starts, the next press stops it)
    //   latch     -> OneShot (plays through once)
    if (holdMode == QLatin1String("momentary"))
        return FERROUS_SOUND_MODE_HOLD;
    if (holdMode == QLatin1String("toggle"))
        return FERROUS_SOUND_MODE_LOOP;
    return FERROUS_SOUND_MODE_ONE_SHOT;
}

quint8 abiRetriggerFor(const QString &retrigger)
{
    if (retrigger == QLatin1String("overlap"))
        return FERROUS_SOUND_RETRIGGER_OVERLAP;
    if (retrigger == QLatin1String("stop"))
        return FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING;
    return FERROUS_SOUND_RETRIGGER_RESTART;
}

double padVolume(const QVariantMap &pad)
{
    bool ok = false;
    const double value = pad.value(QStringLiteral("volume")).toDouble(&ok);
    if (!ok || !std::isfinite(value))
        return 1.0;
    return qBound(0.0, value, 2.0);
}

} // namespace

SoundboardStore::SoundboardStore(EngineBridge *engine, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
{
    m_clock.start();
    m_playingTimer.setInterval(kPlayingPollMs);
    m_playingTimer.setTimerType(Qt::CoarseTimer);
    connect(&m_playingTimer, &QTimer::timeout, this, &SoundboardStore::pollPlaying);

    if (m_engine != nullptr) {
        // The DLL load and the engine start are asynchronous: resolve as soon as the path and a
        // handle exist, and mirror availability changes for the panel.
        connect(m_engine, &EngineBridge::statusChanged, this, [this] {
            resolveExports();
            if (!m_engine->running()) {
                m_pending.clear();
                m_stopOnConfirm.clear();
                m_playing.clear();
                m_playingTimer.stop();
                m_libraryFiles.clear();
                m_libraryFilesReady = false;
            }
            // statusChanged is noisy; only wake the dock when playback actually became available
            // (or stopped being available).
            const bool available = playbackAvailable();
            if (available != m_lastAvailable) {
                m_lastAvailable = available;
                emit playbackChanged();
            }
        });
    }
    resolveExports();
    m_lastAvailable = playbackAvailable();
}

void SoundboardStore::setStoragePath(const QString &path)
{
    if (m_storagePath == path)
        return;
    m_storagePath = path;
    emit storagePathChanged();
    setStatus(QStringLiteral("soundboard: %1").arg(QFileInfo(path).fileName()));
    qInfo().noquote() << "[soundboard] store:" << QDir::toNativeSeparators(path);
}

void SoundboardStore::setStatus(const QString &status)
{
    if (m_statusText == status)
        return;
    m_statusText = status;
    emit statusTextChanged();
}

void SoundboardStore::setLastAction(const QString &action)
{
    if (m_lastAction == action)
        return;
    m_lastAction = action;
    emit lastActionChanged();
}

void SoundboardStore::setPlaybackStatus(const QString &status)
{
    if (m_playbackStatus == status)
        return;
    m_playbackStatus = status;
    emit playbackChanged();
}

// --------------------------------------------------------------- FFI resolution

void SoundboardStore::resolveExports()
{
    if (m_resolved || m_engine == nullptr)
        return;
    const QString path = m_engine->libraryPath();
    if (path.isEmpty())
        return; // the engine DLL loads asynchronously; statusChanged retries
    if (m_library == nullptr) {
        // EngineBridge loads the DLL with PreventUnloadHint; reopening the same path only bumps
        // its refcount, so this can never unload the module the engine runs in.
        auto *library = new QLibrary(path, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        m_library = library;
    }
    m_play = reinterpret_cast<SoundPlayFn>(m_library->resolve("ferrous_soundboard_play"));
    m_release = reinterpret_cast<SoundReleaseFn>(m_library->resolve("ferrous_soundboard_release"));
    m_stopAll = reinterpret_cast<SoundStopAllFn>(m_library->resolve("ferrous_soundboard_stop_all"));
    m_playingJson = reinterpret_cast<SoundPlayingJsonFn>(
        m_library->resolve("ferrous_soundboard_playing_json"));
    m_setDucking = reinterpret_cast<SoundSetDuckingFn>(
        m_library->resolve("ferrous_soundboard_set_ducking"));
    m_stringFree = reinterpret_cast<StringFreeFn>(m_library->resolve("ferrous_string_free"));
    m_resolved = true;
    qInfo().noquote() << "[soundboard] playback FFI:"
                      << (m_play != nullptr ? "present" : "missing")
                      << "| release:" << (m_release != nullptr ? "present" : "missing")
                      << "| stop_all:" << (m_stopAll != nullptr ? "present" : "missing")
                      << "| playing:" << (m_playingJson != nullptr ? "present" : "missing")
                      << "| ducking:" << (m_setDucking != nullptr ? "present" : "missing");
}

bool SoundboardStore::playbackAvailable() const
{
    return m_engine != nullptr && m_engine->running() && m_play != nullptr
            && m_release != nullptr && m_stopAll != nullptr && m_playingJson != nullptr
            && m_stringFree != nullptr;
}

QStringList SoundboardStore::playingIds() const
{
    // The engine's confirmed list plus the plays it has not reported yet. The grace is bounded
    // (kPendingGraceMs), so this is an optimistic lamp, never a claim that something is stuck on.
    QStringList ids = m_playing;
    const qint64 now = m_clock.elapsed();
    for (auto it = m_pending.cbegin(); it != m_pending.cend(); ++it) {
        if (now <= it.value() && !ids.contains(it.key()))
            ids.append(it.key());
    }
    return ids;
}

int SoundboardStore::playingCount() const
{
    return static_cast<int>(playingIds().size());
}

QString SoundboardStore::unavailableReason() const
{
    if (m_engine == nullptr)
        return QStringLiteral("soundboard: no engine bridge (component preview only)");
    if (m_engine->libraryPath().isEmpty())
        return QStringLiteral("soundboard: the engine DLL is not loaded");
    if (!m_engine->running())
        return QStringLiteral("soundboard: the engine is not running");
    if (m_play == nullptr || m_release == nullptr || m_stopAll == nullptr
        || m_playingJson == nullptr)
        return QStringLiteral("soundboard: ferrous_ffi.dll predates the soundboard ABI "
                              "(rebuild it)");
    return QStringLiteral("soundboard: playback unavailable");
}

void SoundboardStore::reportCode(const char *what, qint32 code)
{
    const QString message = m_engine != nullptr ? m_engine->ffiError() : QString();
    setPlaybackStatus(QStringLiteral("%1: %2 - %3")
                          .arg(QString::fromLatin1(what), EngineBridge::codeName(code), message));
}

// --------------------------------------------------------------- pad files

void SoundboardStore::loadLibraryFiles()
{
    m_libraryFiles.clear();
    if (m_engine == nullptr || !m_engine->running())
        return;
    const QByteArray bytes = m_engine->settingsJson().toUtf8();
    if (bytes.isEmpty())
        return;
    const QJsonDocument document = QJsonDocument::fromJson(bytes);
    const QJsonArray pads = document.object()
                                .value(QStringLiteral("soundboard"))
                                .toObject()
                                .value(QStringLiteral("pads"))
                                .toArray();
    for (const QJsonValue &value : pads) {
        const QJsonObject object = value.toObject();
        const QString file = object.value(QStringLiteral("file")).toString();
        if (file.isEmpty() || !QFileInfo::exists(file))
            continue;
        m_libraryFiles.insert(QStringLiteral("id:") + object.value(QStringLiteral("id")).toString(),
                              file);
        m_libraryFiles.insert(QStringLiteral("file:")
                                  + QFileInfo(file).fileName().toLower(),
                              file);
        const QString name = object.value(QStringLiteral("name")).toString().toLower();
        if (!name.isEmpty())
            m_libraryFiles.insert(QStringLiteral("name:") + name, file);
    }
    qInfo().noquote() << "[soundboard] engine pad library:" << m_libraryFiles.size()
                      << "lookup key(s)";
}

QString SoundboardStore::resolvePadFile(const QVariantMap &pad, const QString &padId)
{
    // A picker (or an absolute path typed into the editor) wins. `soundPath` and `file` are
    // accepted for the wiring but are not part of the persisted pad document.
    QString name = pad.value(QStringLiteral("soundPath")).toString().trimmed();
    if (name.isEmpty())
        name = pad.value(QStringLiteral("file")).toString().trimmed();
    if (name.isEmpty())
        name = pad.value(QStringLiteral("soundName")).toString().trimmed();
    if (name.isEmpty())
        return QString();

    const QFileInfo direct(name);
    if (direct.isAbsolute())
        return direct.isFile() ? direct.absoluteFilePath() : QString();

    // Relative names are resolved against where the starter sounds live. The egui shell seeds
    // them into %APPDATA%\Ferrous Studio\sounds; a dev/packaged run may carry assets\sounds.
    QStringList roots;
    roots << QDir(QCoreApplication::applicationDirPath()).filePath(QStringLiteral("sounds"));
    roots << QDir(QCoreApplication::applicationDirPath())
                 .filePath(QStringLiteral("assets/sounds"));
    const QString configDir = qEnvironmentVariable("FERROUS_CONFIG_DIR");
    const QString appData =
        configDir.isEmpty()
            ? QDir(QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation))
                  .filePath(QStringLiteral("Ferrous Studio"))
            : configDir;
    roots << QDir(appData).filePath(QStringLiteral("sounds"));
    roots << QDir(QDir::currentPath()).filePath(QStringLiteral("assets/sounds"));

    for (const QString &root : roots) {
        const QFileInfo candidate(QDir(root).filePath(name));
        if (candidate.isFile())
            return candidate.absoluteFilePath();
    }

    // Last resort: the engine's own soundboard document (the seeded starter pads). Matching is
    // by pad id first, then by file name, then by display name, so the Qt pad model can keep its
    // own ids without duplicating the library.
    const bool justLoaded = !m_libraryFilesReady;
    if (justLoaded) {
        loadLibraryFiles();
        m_libraryFilesReady = true;
    }
    const QFileInfo base(name);
    const QString label = pad.value(QStringLiteral("label")).toString().toLower();
    const auto lookup = [this, &padId, &base, &label]() -> QString {
        const QStringList keys = {
            QStringLiteral("id:") + padId,
            QStringLiteral("file:") + base.fileName().toLower(),
            QStringLiteral("name:") + label,
        };
        for (const QString &key : keys) {
            const auto found = m_libraryFiles.constFind(key);
            if (found != m_libraryFiles.cend())
                return found.value();
        }
        return QString();
    };
    QString found = lookup();
    if (found.isEmpty() && !justLoaded) {
        // The engine's pads may have changed since the first read (another shell, a settings
        // apply); one refresh on a miss keeps a stale cache from hiding a seeded sound.
        loadLibraryFiles();
        found = lookup();
    }
    return found;
}

void SoundboardStore::rememberPad(const QVariantMap &pad)
{
    const QString padId = pad.value(QStringLiteral("padId")).toString();
    if (!padId.isEmpty())
        m_pads.insert(padId, pad);
}

void SoundboardStore::rememberPads(const QVariantList &pads)
{
    for (const QVariant &value : pads)
        rememberPad(value.toMap());
}

// --------------------------------------------------------------- playback

bool SoundboardStore::queuePad(const QString &padId, const QString &path, double volume,
                               quint8 mode, quint8 retrigger, bool optimistic)
{
    if (!playbackAvailable())
        return false;
    FerrousEngine *handle = m_engine->audioHandle();
    if (handle == nullptr)
        return false;

    FerrousSoundPad abi {};
    abi.struct_size = static_cast<quint32>(sizeof(FerrousSoundPad));
    abi.mode = mode;
    abi.retrigger = retrigger;
    abi.volume = static_cast<float>(volume);
    copyInto(abi.id, static_cast<int>(sizeof abi.id), padId.toUtf8());
    copyInto(abi.file, static_cast<int>(sizeof abi.file), path.toUtf8());

    const qint32 code = m_play(handle, &abi);
    if (code != FERROUS_OK) {
        reportCode("soundboard_play", code);
        return false;
    }
    if (optimistic)
        m_pending.insert(padId, m_clock.elapsed() + kPendingGraceMs);
    startPolling();
    return true;
}

bool SoundboardStore::playPad(const QString &padId, const QString &path, double volume,
                              quint8 mode, quint8 retrigger)
{
    return queuePad(padId, path, volume, mode, retrigger, true);
}

void SoundboardStore::startPolling()
{
    if (!m_playingTimer.isActive())
        m_playingTimer.start();
}

void SoundboardStore::stopPad(const QString &padId)
{
    // The engine has no per-pad stop. Re-issuing the play with the stop rule removes the voice it
    // already owns; the file string is only checked for emptiness on that path, so a pad whose
    // file has since moved can still be stopped.
    const QVariantMap pad = m_pads.value(padId);
    QString file = resolvePadFile(pad, padId);
    if (file.isEmpty())
        file = pad.value(QStringLiteral("soundName")).toString().trimmed();
    if (file.isEmpty()) {
        // Nothing to identify the voice with: fall back to the Hold release (a no-op for a
        // OneShot/Loop voice, but it cannot start the pad by accident).
        if (FerrousEngine *handle = m_engine->audioHandle()) {
            const QByteArray id = padId.toUtf8();
            m_release(handle, id.constData());
        }
        return;
    }
    const QString holdMode = pad.value(QStringLiteral("holdMode")).toString();
    queuePad(padId, file, padVolume(pad), abiModeFor(holdMode),
             FERROUS_SOUND_RETRIGGER_STOP_IF_PLAYING, false);
}

void SoundboardStore::noteTriggered(const QVariantMap &pad)
{
    const QString padId = pad.value(QStringLiteral("padId")).toString();
    const QString label = pad.value(QStringLiteral("label")).toString();
    const QString shown = label.isEmpty() ? padId : label;
    if (padId.isEmpty()) {
        setPlaybackStatus(QStringLiteral("soundboard: this pad has no id"));
        return;
    }
    rememberPad(pad);

    resolveExports();
    if (!playbackAvailable()) {
        setPlaybackStatus(unavailableReason());
        const QString sound = pad.value(QStringLiteral("soundName")).toString();
        setLastAction(QStringLiteral("triggered %1 · no audio").arg(shown));
        qInfo().noquote() << "[soundboard] padTriggered" << padId << label
                          << (sound.isEmpty() ? QStringLiteral("(no sound)") : sound)
                          << "-" << m_playbackStatus;
        emit playbackChanged();
        return;
    }

    const QString path = resolvePadFile(pad, padId);
    if (path.isEmpty()) {
        const QString sound = pad.value(QStringLiteral("soundName")).toString();
        setPlaybackStatus(QStringLiteral("soundboard: cannot find \"%1\" for %2")
                              .arg(sound.isEmpty() ? QStringLiteral("(no sound)") : sound, shown));
        setLastAction(QStringLiteral("triggered %1 · file not found").arg(shown));
        qInfo().noquote() << "[soundboard] padTriggered" << padId << "- file not found:"
                          << (sound.isEmpty() ? QStringLiteral("(no sound)") : sound);
        emit playbackChanged();
        return;
    }

    const QString holdMode = pad.value(QStringLiteral("holdMode")).toString();
    const QString retrigger = pad.value(QStringLiteral("retrigger")).toString();
    // A new press cancels a stop that was still waiting for the previous play to be confirmed.
    m_stopOnConfirm.remove(padId);
    if (playPad(padId, path, padVolume(pad), abiModeFor(holdMode), abiRetriggerFor(retrigger))) {
        setPlaybackStatus(QString());
        setLastAction(QStringLiteral("playing %1 · %2").arg(shown, holdMode));
        qInfo().noquote() << "[soundboard] padTriggered" << padId << label << holdMode
                          << retrigger << "-" << QDir::toNativeSeparators(path);
    } else {
        setLastAction(QStringLiteral("triggered %1 · engine error").arg(shown));
    }
}

void SoundboardStore::noteReleased(const QString &padId)
{
    if (padId.isEmpty())
        return;
    const QVariantMap pad = m_pads.value(padId);
    // Remembered before the bookkeeping below clears it: a press whose play the poll has not
    // confirmed yet is stopped as soon as it appears (see pollPlaying).
    const bool wasPending = m_pending.contains(padId);
    m_pending.remove(padId);

    resolveExports();
    if (!playbackAvailable()) {
        setPlaybackStatus(unavailableReason());
        setLastAction(QStringLiteral("released %1 · no audio").arg(padId));
        emit playbackChanged();
        return;
    }

    const QString holdMode = pad.value(QStringLiteral("holdMode")).toString();
    if (holdMode == QLatin1String("momentary")) {
        // The only mode whose voice is gated by release.
        if (FerrousEngine *handle = m_engine->audioHandle()) {
            const QByteArray id = padId.toUtf8();
            const qint32 code = m_release(handle, id.constData());
            if (code != FERROUS_OK)
                reportCode("soundboard_release", code);
        }
        setLastAction(QStringLiteral("released %1").arg(padId));
    } else if (m_playing.contains(padId)) {
        stopPad(padId);
        setLastAction(QStringLiteral("stopped %1").arg(padId));
    } else if (wasPending) {
        // Queued but not confirmed by the poll yet: stopping now could turn into the engine's
        // "not playing, so start it" branch. Stop as soon as the poll sees it.
        m_stopOnConfirm.insert(padId, m_clock.elapsed() + kPendingGraceMs);
        startPolling();
        setLastAction(QStringLiteral("released %1").arg(padId));
    } else {
        // Nothing was sounding: a no-op, not a stop-all.
        setLastAction(QStringLiteral("released %1").arg(padId));
    }
    emit playbackChanged();
}

void SoundboardStore::noteStopAll()
{
    resolveExports();
    if (!playbackAvailable()) {
        setPlaybackStatus(unavailableReason());
        setLastAction(QStringLiteral("stop all · no audio"));
        emit playbackChanged();
        return;
    }
    FerrousEngine *handle = m_engine->audioHandle();
    const qint32 code = handle != nullptr ? m_stopAll(handle) : FERROUS_E_NOT_RUNNING;
    if (code != FERROUS_OK) {
        reportCode("soundboard_stop_all", code);
        return;
    }
    m_pending.clear();
    m_stopOnConfirm.clear();
    m_playing.clear();
    m_playingTimer.stop();
    setPlaybackStatus(QString());
    setLastAction(QStringLiteral("stop all"));
    qInfo().noquote() << "[soundboard] stopAllRequested";
    emit playbackChanged();
}

void SoundboardStore::previewPad(const QVariantMap &pad)
{
    const QString padId = pad.value(QStringLiteral("padId")).toString();
    const QString label = pad.value(QStringLiteral("label")).toString();
    const QString shown = label.isEmpty() ? padId : label;
    if (padId.isEmpty()) {
        setPlaybackStatus(QStringLiteral("soundboard: this pad has no id"));
        return;
    }
    rememberPad(pad);

    resolveExports();
    if (!playbackAvailable()) {
        setPlaybackStatus(unavailableReason());
        setLastAction(QStringLiteral("preview %1 · no audio").arg(shown));
        emit playbackChanged();
        return;
    }
    const QString path = resolvePadFile(pad, padId);
    if (path.isEmpty()) {
        setPlaybackStatus(QStringLiteral("soundboard: cannot find \"%1\" for %2")
                              .arg(pad.value(QStringLiteral("soundName")).toString(), shown));
        setLastAction(QStringLiteral("preview %1 · file not found").arg(shown));
        return;
    }
    // A preview plays the clip once instead of adopting the pad's own mode, so a momentary or
    // looping pad is not left gated/looping just because someone auditioned it from the editor.
    // (If that pad is already sounding as a loop, the engine restarts the voice it owns instead;
    // the user started it, so that voice keeps its own lifetime.)
    m_stopOnConfirm.remove(padId);
    if (playPad(padId, path, padVolume(pad), FERROUS_SOUND_MODE_ONE_SHOT,
                FERROUS_SOUND_RETRIGGER_RESTART)) {
        setPlaybackStatus(QString());
        setLastAction(QStringLiteral("preview %1").arg(shown));
        qInfo().noquote() << "[soundboard] preview" << padId << QDir::toNativeSeparators(path);
    } else {
        setLastAction(QStringLiteral("preview %1 · engine error").arg(shown));
    }
}

bool SoundboardStore::setDucking(double db, const QStringList &channels)
{
    resolveExports();
    if (!playbackAvailable() || m_setDucking == nullptr) {
        setPlaybackStatus(unavailableReason());
        return false;
    }
    FerrousEngine *handle = m_engine->audioHandle();
    if (handle == nullptr)
        return false;

    QJsonArray array;
    for (const QString &id : channels)
        array.append(id);
    const QByteArray json = QJsonDocument(array).toJson(QJsonDocument::Compact);
    const qint32 code = m_setDucking(handle, static_cast<float>(db), json.constData());
    if (code != FERROUS_OK) {
        reportCode("soundboard_set_ducking", code);
        return false;
    }
    qInfo().noquote() << "[soundboard] ducking:" << db << "dB on" << array.size()
                      << "channel(s)";
    return true;
}

void SoundboardStore::noteBrowse(const QString &padId)
{
    setLastAction(QStringLiteral("browse %1 (no picker yet)").arg(padId));
    qInfo().noquote() << "[soundboard] browseRequested" << padId
                      << "- stub: native file picker comes with the backend";
}

void SoundboardStore::pollPlaying()
{
    if (!playbackAvailable()) {
        m_pending.clear();
        m_stopOnConfirm.clear();
        if (!m_playing.isEmpty()) {
            m_playing.clear();
            emit playbackChanged();
        }
        m_playingTimer.stop();
        return;
    }
    FerrousEngine *handle = m_engine->audioHandle();
    if (handle == nullptr) {
        m_playingTimer.stop();
        return;
    }

    char *raw = nullptr;
    const qint32 code = m_playingJson(handle, &raw);
    if (code != FERROUS_OK) {
        reportCode("soundboard_playing_json", code);
        m_playingTimer.stop();
        return;
    }
    QString json;
    if (raw != nullptr) {
        json = QString::fromUtf8(raw);
        m_stringFree(raw);
    }
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        setPlaybackStatus(QStringLiteral("soundboard_playing_json returned malformed JSON"));
        m_playingTimer.stop();
        return;
    }

    QStringList confirmed;
    const QJsonArray ids = document.object().value(QStringLiteral("ids")).toArray();
    for (const QJsonValue &value : ids) {
        if (value.isString())
            confirmed.append(value.toString());
    }

    // A deferred stop (a press whose play had not been confirmed yet) runs as soon as the engine
    // reports the voice; it is dropped if the voice never appears.
    const qint64 now = m_clock.elapsed();
    QStringList stops;
    for (auto it = m_stopOnConfirm.begin(); it != m_stopOnConfirm.end();) {
        if (confirmed.contains(it.key())) {
            stops.append(it.key());
            it = m_stopOnConfirm.erase(it);
        } else if (now > it.value()) {
            it = m_stopOnConfirm.erase(it);
        } else {
            ++it;
        }
    }

    // Merge the startup grace: a just-queued pad stays lit until the poll confirms it or the
    // grace expires, so the indicator does not blink while the decoder starts.
    QStringList merged = confirmed;
    for (auto it = m_pending.begin(); it != m_pending.end();) {
        const bool seen = confirmed.contains(it.key());
        if (seen || now > it.value()) {
            it = m_pending.erase(it);
            continue;
        }
        if (!merged.contains(it.key()))
            merged.append(it.key());
        ++it;
    }

    for (const QString &padId : stops) {
        stopPad(padId);
        merged.removeAll(padId);
    }

    if (merged != m_playing) {
        m_playing = merged;
        emit playbackChanged();
    }
    if (m_playing.isEmpty() && m_pending.isEmpty() && m_stopOnConfirm.isEmpty())
        m_playingTimer.stop();
}

// --------------------------------------------------------------- persistence

QVariantList SoundboardStore::load()
{
    QVariantList pads;
    if (m_storagePath.isEmpty() || !QFileInfo::exists(m_storagePath)) {
        setStatus(QStringLiteral("soundboard: no pads loaded"));
        return pads;
    }

    QFile file(m_storagePath);
    if (!file.open(QIODevice::ReadOnly)) {
        setStatus(QStringLiteral("soundboard: cannot read %1")
                      .arg(QFileInfo(m_storagePath).fileName()));
        qWarning().noquote() << "[soundboard] cannot read"
                             << QDir::toNativeSeparators(m_storagePath);
        return pads;
    }

    QJsonParseError parseError {};
    const auto doc = QJsonDocument::fromJson(file.readAll(), &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        setStatus(QStringLiteral("soundboard: invalid JSON (%1)").arg(parseError.errorString()));
        qWarning().noquote() << "[soundboard] invalid JSON:"
                             << QDir::toNativeSeparators(m_storagePath) << parseError.errorString();
        return pads;
    }

    QJsonArray array;
    if (doc.isArray()) {
        array = doc.array();
    } else {
        const QJsonObject envelope = doc.object();
        if (envelope.value("schema").toString() != QString::fromLatin1(kSchema)
            || envelope.value("schemaVersion").toInt(-1) != kSchemaVersion) {
            setStatus(QStringLiteral("soundboard: unsupported pad document"));
            qWarning().noquote() << "[soundboard] unsupported pad document"
                                 << QDir::toNativeSeparators(m_storagePath);
            return pads;
        }
        array = envelope.value("pads").toArray();
    }

    pads.reserve(array.size());
    for (const auto &value : array)
        pads.append(value.toObject().toVariantMap());

    m_padCount = static_cast<int>(pads.size());
    rememberPads(pads);
    setStatus(QStringLiteral("soundboard: loaded %1 pad(s)").arg(m_padCount));
    qInfo().noquote() << "[soundboard] loaded" << m_padCount << "pad(s) from"
                      << QDir::toNativeSeparators(m_storagePath);
    return pads;
}

bool SoundboardStore::persist(const QVariantList &pads)
{
    if (m_storagePath.isEmpty()) {
        setStatus(QStringLiteral("soundboard: no storage path"));
        return false;
    }

    const QString dir = QFileInfo(m_storagePath).absolutePath();
    if (!QDir().mkpath(dir)) {
        setStatus(QStringLiteral("soundboard: cannot create storage directory"));
        return false;
    }

    QJsonArray array;
    for (const auto &value : pads)
        array.append(normalizePad(value.toMap()));

    QJsonObject envelope {
        { "schema", QString::fromLatin1(kSchema) },
        { "schemaVersion", kSchemaVersion },
        { "app", QStringLiteral("FerrousStudio") },
        { "savedAt", QDateTime::currentDateTimeUtc().toString(Qt::ISODate) },
        { "padCount", array.size() },
        { "pads", array },
    };

    QSaveFile file(m_storagePath);
    if (!file.open(QIODevice::WriteOnly)) {
        setStatus(QStringLiteral("soundboard: cannot write %1")
                      .arg(QFileInfo(m_storagePath).fileName()));
        return false;
    }
    const QByteArray bytes = QJsonDocument(envelope).toJson(QJsonDocument::Indented);
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        setStatus(QStringLiteral("soundboard: atomic write failed"));
        return false;
    }

    m_padCount = array.size();
    rememberPads(pads);
    setStatus(QStringLiteral("soundboard: saved %1 pad(s)").arg(m_padCount));
    setLastAction(QStringLiteral("saved %1 pad(s)").arg(m_padCount));
    qInfo().noquote() << "[soundboard] saved" << m_padCount << "pad(s)" << bytes.size()
                      << "bytes to" << QDir::toNativeSeparators(m_storagePath);
    return true;
}
