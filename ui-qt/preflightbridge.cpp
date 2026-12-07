#include "preflightbridge.h"

#include "configbridge.h"
#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDesktopServices>
#include <QDir>
#include <QFileInfo>
#include <QHash>
#include <QJsonArray>
#include <QJsonDocument>
#include <QMetaObject>
#include <QUrl>

#include <cstring>

namespace {

constexpr int kPollMs = 66; // ~15 Hz while a run is live
constexpr int kMaxEventsPerPoll = 8;

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString statusText(int status)
{
    switch (status) {
    case FERROUS_PREFLIGHT_STATUS_OK:
        return QStringLiteral("ok");
    case FERROUS_PREFLIGHT_STATUS_WARN:
        return QStringLiteral("warn");
    case FERROUS_PREFLIGHT_STATUS_FAIL:
        return QStringLiteral("fail");
    default:
        return QStringLiteral("pending");
    }
}

QString jsonString(const QJsonObject &object, const char *key)
{
    return object.value(QLatin1String(key)).toString();
}

QJsonObject nested(const QJsonObject &root, const char *key)
{
    return root.value(QLatin1String(key)).toObject();
}

// Never echo a server URL that may carry a stream key: keep scheme, host and
// port only. The preflight crate does the same inside its own parser.
QString safeServer(const QString &server)
{
    const QString trimmed = server.trimmed();
    if (trimmed.isEmpty())
        return QStringLiteral("(none)");
    const QUrl url(trimmed);
    if (!url.isValid() || url.scheme().isEmpty() || url.host().isEmpty())
        return QStringLiteral("(configured)");
    QString text = url.scheme() + QStringLiteral("://") + url.host();
    if (url.port() > 0)
        text += QLatin1Char(':') + QString::number(url.port());
    return text;
}

} // namespace

PreflightBridge::PreflightBridge(EngineBridge *engine, ConfigBridge *config, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
    , m_config(config)
{
    m_pollTimer.setInterval(kPollMs);
    m_pollTimer.setTimerType(Qt::CoarseTimer);
    connect(&m_pollTimer, &QTimer::timeout, this, &PreflightBridge::poll);
    connect(this, &PreflightBridge::wake, this, &PreflightBridge::poll,
            Qt::QueuedConnection);

    // The media gate polls on its own timer: a dialog run and a gate check are
    // independent handles.
    m_mediaPollTimer.setInterval(kPollMs);
    m_mediaPollTimer.setTimerType(Qt::CoarseTimer);
    connect(&m_mediaPollTimer, &QTimer::timeout, this, &PreflightBridge::pollMedia);

    resetRows();
    loadLibrary();
}

PreflightBridge::~PreflightBridge()
{
    m_pollTimer.stop();
    m_mediaPollTimer.stop();
    releaseHandle();
    releaseMediaHandle();
}

bool PreflightBridge::available() const
{
    return m_abiOk && m_abiVersionFn && m_stringFreeFn && m_lastErrorFn && m_startFn
        && m_pollFn && m_resultFn && m_cancelFn && m_freeFn;
}

void PreflightBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_PREFLIGHT_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_preflight_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_preflight_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_preflight_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_preflight_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_preflight_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[preflight] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_preflight_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-preflight-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[preflight] library not found; Pre-flight disabled";
        return;
    }

    m_abiVersionFn = resolveAs<quint32 (*)()>(m_library, "ferrous_preflight_abi_version");
    m_versionStringFn =
        resolveAs<const char *(*)()>(m_library, "ferrous_preflight_version_string");
    m_lastErrorFn = resolveAs<const char *(*)()>(m_library, "ferrous_preflight_last_error");
    m_stringFreeFn = resolveAs<void (*)(char *)>(m_library, "ferrous_preflight_string_free");
    m_startFn = resolveAs<FerrousPreflight *(*)(const char *, FerrousPreflightNotifyFn, void *)>(
        m_library, "ferrous_preflight_start");
    m_pollFn = resolveAs<qint32 (*)(FerrousPreflight *, FerrousPreflightEvent *, quint32,
                                    quint64 *)>(m_library, "ferrous_preflight_poll_event");
    m_resultFn = resolveAs<qint32 (*)(FerrousPreflight *, char **)>(
        m_library, "ferrous_preflight_result_json");
    m_cancelFn = resolveAs<qint32 (*)(FerrousPreflight *)>(m_library, "ferrous_preflight_cancel");
    m_freeFn = resolveAs<void (*)(FerrousPreflight *)>(m_library, "ferrous_preflight_free");

    if (!m_abiVersionFn || !m_stringFreeFn || !m_lastErrorFn) {
        m_detail = QStringLiteral("Pre-flight DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[preflight]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersionFn();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_PREFLIGHT_ABI_VERSION) {
        m_detail = QStringLiteral("Pre-flight ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_PREFLIGHT_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[preflight]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_startFn)
        missing << QStringLiteral("start");
    if (!m_pollFn)
        missing << QStringLiteral("poll_event");
    if (!m_resultFn)
        missing << QStringLiteral("result_json");
    if (!m_cancelFn)
        missing << QStringLiteral("cancel");
    if (!m_freeFn)
        missing << QStringLiteral("free");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Pre-flight DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[preflight]" << m_detail;
        return;
    }

    m_versionString = m_versionStringFn ? QString::fromUtf8(m_versionStringFn())
                                        : QStringLiteral("unknown");
    m_abiOk = true;
    qInfo().noquote() << "[preflight] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString << "| poll:" << pollHz()
                      << "Hz";
}

void PreflightBridge::resetRows()
{
    struct RowSeed {
        const char *id;
        const char *label;
    };
    static const RowSeed seeds[] = {
        {"ffmpeg", "FFmpeg"},
        {"encoders", "Video and audio encoders"},
        {"ingest", "Streaming server"},
        {"disk", "Recording folder"},
        {"obs_host", "OBS plugin host"},
    };

    m_rows.clear();
    for (const RowSeed &seed : seeds) {
        m_rows.append(QVariantMap{
            {QStringLiteral("id"), QString::fromLatin1(seed.id)},
            {QStringLiteral("label"), QString::fromLatin1(seed.label)},
            {QStringLiteral("status"), QStringLiteral("pending")},
            {QStringLiteral("detail"), QStringLiteral("Waiting for the run...")},
            {QStringLiteral("fix"), QString()},
            {QStringLiteral("fixAction"), QVariantMap()},
            {QStringLiteral("data"), QVariantMap()},
            {QStringLiteral("folder"), QString()},
        });
    }
    emit rowsChanged();
}

QString PreflightBridge::buildConfig() const
{
    QJsonObject settings;
    QString text = m_config ? m_config->document() : QString();
    if (text.trimmed().isEmpty() && m_engine)
        text = m_engine->settingsJson();
    if (!text.trimmed().isEmpty()) {
        const QJsonDocument document = QJsonDocument::fromJson(text.toUtf8());
        if (document.isObject())
            settings = document.object();
    }

    const QJsonObject stream = nested(settings, "stream");
    const QJsonObject encoder = nested(stream, "encoder");
    const QJsonObject record = nested(settings, "record");
    const QJsonObject video = nested(settings, "video");

    int width = video.value(QStringLiteral("output_width")).toInt();
    int height = video.value(QStringLiteral("output_height")).toInt();
    if (width <= 0)
        width = video.value(QStringLiteral("base_width")).toInt();
    if (height <= 0)
        height = video.value(QStringLiteral("base_height")).toInt();
    const int fps = video.value(QStringLiteral("fps")).toInt();
    const int bitrate = encoder.value(QStringLiteral("bitrate_kbps")).toInt();

    QJsonObject config;
    const QString ffmpeg = jsonString(settings, "ffmpeg_path");
    if (!ffmpeg.trimmed().isEmpty())
        config.insert(QStringLiteral("ffmpeg_path"), ffmpeg);
    const QString folder = jsonString(record, "folder");
    if (!folder.trimmed().isEmpty())
        config.insert(QStringLiteral("record_folder"), folder);
    const QString server = jsonString(stream, "server");
    if (!server.trimmed().isEmpty())
        config.insert(QStringLiteral("server"), server);

    if (width > 0 && height > 0 && fps > 0) {
        QJsonObject videoOut;
        videoOut.insert(QStringLiteral("width"), width);
        videoOut.insert(QStringLiteral("height"), height);
        videoOut.insert(QStringLiteral("fps"), fps);
        config.insert(QStringLiteral("video"), videoOut);
    }
    if (bitrate > 0) {
        QJsonObject encoderOut;
        encoderOut.insert(QStringLiteral("bitrate_kbps"), bitrate);
        config.insert(QStringLiteral("encoder"), encoderOut);
    }

    return QString::fromUtf8(QJsonDocument(config).toJson(QJsonDocument::Compact));
}

QString PreflightBridge::describeConfig(const QJsonObject &config) const
{
    const QJsonObject video = nested(config, "video");
    const QJsonObject encoder = nested(config, "encoder");
    const QString ffmpeg = jsonString(config, "ffmpeg_path");
    const QString folder = jsonString(config, "record_folder");
    const QString server = jsonString(config, "server");

    QStringList parts;
    parts << QStringLiteral("ffmpeg: %1")
                 .arg(ffmpeg.isEmpty() ? QStringLiteral("auto (exe dir / PATH)")
                                       : shortPath(ffmpeg));
    parts << QStringLiteral("folder: %1")
                 .arg(folder.isEmpty() ? QStringLiteral("not set") : shortPath(folder));
    parts << QStringLiteral("server: %1").arg(safeServer(server));
    if (video.isEmpty()) {
        parts << QStringLiteral("video: defaults");
    } else {
        parts << QStringLiteral("%1x%2@%3")
                     .arg(video.value(QStringLiteral("width")).toInt())
                     .arg(video.value(QStringLiteral("height")).toInt())
                     .arg(video.value(QStringLiteral("fps")).toInt());
    }
    if (!encoder.isEmpty()) {
        parts << QStringLiteral("%1 kbps")
                     .arg(encoder.value(QStringLiteral("bitrate_kbps")).toInt());
    }
    return parts.join(QStringLiteral("  -  "));
}

// ---------------------------------------------------------------------------
// Media gate: FFmpeg + encoders only
// ---------------------------------------------------------------------------

// The live engine document wins over the Settings draft: the gate must answer
// "what will Start actually run", and Settings edits only take effect on
// Apply. The draft is only the fallback while Settings is open and the engine
// cannot answer.
QString PreflightBridge::settingsDocument() const
{
    QString text = m_engine ? m_engine->settingsJson() : QString();
    if (text.trimmed().isEmpty() && m_config)
        text = m_config->document();
    return text;
}

QString PreflightBridge::currentMediaPath() const
{
    const QJsonDocument document = QJsonDocument::fromJson(settingsDocument().toUtf8());
    if (!document.isObject())
        return QString();
    return jsonString(document.object(), "ffmpeg_path");
}

QString PreflightBridge::buildMediaConfig() const
{
    QJsonObject settings;
    const QJsonDocument document = QJsonDocument::fromJson(settingsDocument().toUtf8());
    if (document.isObject())
        settings = document.object();

    const QJsonObject video = nested(settings, "video");
    int width = video.value(QStringLiteral("output_width")).toInt();
    int height = video.value(QStringLiteral("output_height")).toInt();
    if (width <= 0)
        width = video.value(QStringLiteral("base_width")).toInt();
    if (height <= 0)
        height = video.value(QStringLiteral("base_height")).toInt();
    const int fps = video.value(QStringLiteral("fps")).toInt();

    QJsonObject config;
    const QString ffmpeg = jsonString(settings, "ffmpeg_path");
    if (!ffmpeg.trimmed().isEmpty())
        config.insert(QStringLiteral("ffmpeg_path"), ffmpeg);
    if (width > 0 && height > 0 && fps > 0) {
        QJsonObject videoOut;
        videoOut.insert(QStringLiteral("width"), width);
        videoOut.insert(QStringLiteral("height"), height);
        videoOut.insert(QStringLiteral("fps"), fps);
        config.insert(QStringLiteral("video"), videoOut);
    }
    // The startup gate only needs to know whether an output can start: the
    // ingest probe is a network check and the disk/folder side effects are not
    // part of "can Record run". Pre-flight still runs all five when opened.
    config.insert(QStringLiteral("checks"),
                  QJsonArray{QStringLiteral("ffmpeg"), QStringLiteral("encoders")});
    return QString::fromUtf8(QJsonDocument(config).toJson(QJsonDocument::Compact));
}

bool PreflightBridge::startMediaRun()
{
    if (!available()) {
        // No checker means no verdict: the gate stays open and the output FFI
        // keeps its own error path. Recording must never be blocked by a
        // missing optional DLL.
        m_mediaState = QStringLiteral("idle");
        m_mediaError =
            QStringLiteral("Pre-flight bridge unavailable; the media check was skipped");
        m_mediaDetail = m_mediaError;
        m_mediaChecked = false;
        m_mediaReady = true;
        m_mediaProblem.clear();
        qWarning().noquote() << "[media] recheck skipped:" << m_mediaError;
        emit mediaChanged();
        return false;
    }

    const QString configJson = buildMediaConfig();
    const QJsonObject config = QJsonDocument::fromJson(configJson.toUtf8()).object();
    const QString configuredPath = jsonString(config, "ffmpeg_path");

    m_mediaFfmpegPath = configuredPath;
    m_mediaResolvedPath.clear();
    m_mediaError.clear();
    // The previous verdict stays in force while the new run is in flight: a
    // settings apply must not open the Start gate for the ~200 ms the check
    // takes. `mediaChecking` says a newer answer is on the way.
    m_mediaState = QStringLiteral("starting");
    ++m_mediaRuns;

    const QByteArray encoded = configJson.toUtf8();
    // No notify callback: the 66 ms poll is cheap and this keeps the dialog's
    // wake-up route (and its event queue) untouched.
    FerrousPreflight *handle =
        m_startFn(encoded.constData(), nullptr, nullptr);
    if (!handle) {
        m_mediaError = takeError();
        if (m_mediaError.isEmpty())
            m_mediaError = QStringLiteral("the media check could not start");
        m_mediaState = QStringLiteral("failed");
        qWarning().noquote() << "[media] start rejected:" << m_mediaError;
        emit mediaChanged();
        return false;
    }

    m_mediaHandle = handle;
    m_mediaState = QStringLiteral("running");
    m_mediaClock.start();
    m_mediaPollTimer.start();
    qInfo().noquote() << "[media] check started | ffmpeg:"
                      << (configuredPath.isEmpty() ? QStringLiteral("auto (exe dir / PATH)")
                                                   : shortPath(configuredPath));
    emit mediaChanged();
    return true;
}

bool PreflightBridge::recheckMedia()
{
    if (m_mediaHandle) {
        // Newer settings arrived while a check was live. Do not cancel and wait
        // on the GUI thread; start the fresh run as soon as this one reports.
        m_mediaRestart = true;
        qInfo().noquote() << "[media] recheck queued behind the run in flight";
        return true;
    }
    return startMediaRun();
}

void PreflightBridge::pollMedia()
{
    if (!m_mediaHandle || !m_pollFn)
        return;

    FerrousPreflightEvent events[kMaxEventsPerPoll];
    std::memset(events, 0, sizeof(events));
    for (FerrousPreflightEvent &event : events)
        event.struct_size = sizeof(FerrousPreflightEvent);

    quint64 dropped = 0;
    const int count = m_pollFn(m_mediaHandle, events, kMaxEventsPerPoll, &dropped);
    if (count < 0) {
        m_mediaError = takeError();
        if (m_mediaError.isEmpty())
            m_mediaError = QStringLiteral("media check event poll failed");
        finishMediaRun(QStringLiteral("failed"), m_mediaError);
        return;
    }

    for (int i = 0; i < count; ++i) {
        const FerrousPreflightEvent &event = events[i];
        switch (event.kind) {
        case FERROUS_PREFLIGHT_EVENT_CHECK:
            break;
        case FERROUS_PREFLIGHT_EVENT_DONE: {
            char *raw = nullptr;
            if (m_resultFn && m_resultFn(m_mediaHandle, &raw) == FERROUS_PREFLIGHT_OK && raw) {
                const QString json = QString::fromUtf8(raw);
                m_stringFreeFn(raw);
                const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
                if (document.isObject())
                    evaluateMedia(document.object(), m_mediaFfmpegPath);
                else
                    m_mediaError = QStringLiteral("the media check returned malformed JSON");
            } else {
                m_mediaError = QStringLiteral("the media check produced no result");
            }
            finishMediaRun(m_mediaError.isEmpty() ? QStringLiteral("done")
                                                  : QStringLiteral("failed"),
                           m_mediaError);
            return;
        }
        case FERROUS_PREFLIGHT_EVENT_FAILED:
            m_mediaError = QString::fromUtf8(event.message);
            if (m_mediaError.isEmpty())
                m_mediaError = QStringLiteral("the media check failed");
            finishMediaRun(QStringLiteral("failed"), m_mediaError);
            return;
        case FERROUS_PREFLIGHT_EVENT_CANCELLED:
            finishMediaRun(QStringLiteral("cancelled"), QString());
            return;
        default:
            break;
        }
    }
}

void PreflightBridge::evaluateMedia(const QJsonObject &root, const QString &configuredPath)
{
    QString ffmpegStatus;
    QString ffmpegDetail;
    QString encoderStatus;
    QString encoderDetail;
    QString resolved;

    const QJsonArray checks = root.value(QStringLiteral("checks")).toArray();
    for (const QJsonValue &value : checks) {
        const QJsonObject check = value.toObject();
        const QString id = check.value(QStringLiteral("id")).toString();
        if (id == QLatin1String("ffmpeg")) {
            ffmpegStatus = check.value(QStringLiteral("status")).toString();
            ffmpegDetail = check.value(QStringLiteral("detail")).toString();
            resolved = check.value(QStringLiteral("data"))
                           .toObject()
                           .value(QStringLiteral("path"))
                           .toString();
        } else if (id == QLatin1String("encoders")) {
            encoderStatus = check.value(QStringLiteral("status")).toString();
            encoderDetail = check.value(QStringLiteral("detail")).toString();
            // The check carries which encoders this FFmpeg build has; the Settings picker uses it
            // instead of asking the user to type an encoder name. Preference order matches the
            // engine's own default choice.
            const QJsonObject support = check.value(QStringLiteral("data"))
                                            .toObject()
                                            .value(QStringLiteral("encoders"))
                                            .toObject();
            struct Choice {
                const char *value;
                const char *name;
            };
            static const Choice choices[] = {
                {"h264_nvenc", "NVENC - H.264"},
                {"hevc_nvenc", "NVENC - HEVC"},
                {"av1_nvenc", "NVENC - AV1"},
                {"libx264", "CPU - H.264 (libx264)"},
            };
            QVariantList list;
            for (const Choice &choice : choices) {
                if (support.value(QLatin1String(choice.value)).toBool()) {
                    list.append(QVariantMap{
                        {QStringLiteral("value"), QString::fromLatin1(choice.value)},
                        {QStringLiteral("name"), QString::fromUtf8(choice.name)}});
                }
            }
            m_encoderChoices = list;
            qInfo().noquote() << "[preflight] encoder choices:" << list.size()
                              << (list.isEmpty()
                                      ? QStringLiteral("none; the encoder field stays text")
                                      : QStringLiteral("available for the Settings picker"));
        }
    }

    // `locate_ffmpeg` falls back to the exe directory and PATH when the
    // configured path is gone, exactly like the app. That keeps the checker
    // honest about what would run, but the person still pointed Settings at a
    // file that is not there: Start must say so instead of silently ignoring
    // it. A bare name ("ffmpeg") is a PATH lookup and is not checked here.
    const QString cleaned = configuredPath.trimmed().remove(QLatin1Char('"')).trimmed();
    const bool bareName = !cleaned.contains(QLatin1Char('/'))
                          && !cleaned.contains(QLatin1Char('\\'));
    const bool configuredMissing = !cleaned.isEmpty() && !bareName
                                   && !QFileInfo(cleaned).isFile();

    QString problem;
    if (ffmpegStatus == QLatin1String("fail") && !ffmpegDetail.isEmpty()) {
        problem = ffmpegDetail;
    } else if (configuredMissing) {
        problem = QStringLiteral(
                      "The FFmpeg path in Settings (%1) does not exist. Clear it to use the "
                      "FFmpeg next to Ferrous Studio, or point Settings -> Advanced at a real "
                      "ffmpeg.exe.")
                      .arg(QDir::toNativeSeparators(cleaned));
    } else if (encoderStatus == QLatin1String("fail") && !encoderDetail.isEmpty()) {
        problem = encoderDetail;
    } else if (ffmpegStatus.isEmpty()) {
        problem = QStringLiteral("The FFmpeg check produced no answer; recording cannot be "
                                 "confirmed ready.");
    }

    m_mediaChecked = true;
    m_mediaReady = problem.isEmpty();
    m_mediaProblem = problem;
    m_mediaResolvedPath = resolved;
    if (m_mediaReady) {
        // The detail is the passing ffmpeg line plus the encoder status, so the
        // banner's tooltip can explain what was found. Never a settings value.
        m_mediaDetail = ffmpegDetail;
        if (encoderStatus == QLatin1String("warn") && !encoderDetail.isEmpty())
            m_mediaDetail += QStringLiteral(" ") + encoderDetail;
    } else {
        m_mediaDetail = problem;
    }
    ++m_mediaCheckId;

    qInfo().noquote() << "[media] check result: ready="
                      << (m_mediaReady ? QStringLiteral("yes") : QStringLiteral("no"))
                      << "| ffmpeg:" << (ffmpegStatus.isEmpty() ? QStringLiteral("-") : ffmpegStatus)
                      << "| encoders:"
                      << (encoderStatus.isEmpty() ? QStringLiteral("-") : encoderStatus)
                      << "| configured:"
                      << (configuredPath.isEmpty() ? QStringLiteral("(auto)")
                                                   : shortPath(configuredPath))
                      << "| resolved:"
                      << (resolved.isEmpty() ? QStringLiteral("-") : shortPath(resolved));
    if (!m_mediaReady)
        qWarning().noquote() << "[media] output starts blocked:" << m_mediaProblem;
}

void PreflightBridge::finishMediaRun(const QString &state, const QString &error)
{
    m_mediaState = state;
    if (!error.isEmpty())
        m_mediaError = error;
    if (!m_mediaError.isEmpty())
        qWarning().noquote() << "[media] check" << state << ":" << m_mediaError;
    m_mediaPollTimer.stop();
    releaseMediaHandle();
    emit mediaChanged();
    if (m_mediaRestart) {
        m_mediaRestart = false;
        startMediaRun();
    }
}

void PreflightBridge::releaseMediaHandle()
{
    if (!m_mediaHandle || m_mediaFreeing)
        return;
    m_mediaFreeing = true;
    FerrousPreflight *handle = m_mediaHandle;
    m_mediaHandle = nullptr;
    if (m_freeFn)
        m_freeFn(handle);
    m_mediaFreeing = false;
    emit mediaChanged();
}

void PreflightBridge::cancelMediaCheck()
{
    m_mediaRestart = false;
    if (m_mediaHandle && m_cancelFn)
        m_cancelFn(m_mediaHandle);
    m_mediaPollTimer.stop();
    releaseMediaHandle();
}

bool PreflightBridge::applyMediaFix()
{
    if (!available())
        return false;
    // The same action the ffmpeg pre-flight row carries: Settings -> Advanced,
    // focus the FFmpeg path. Nothing is written or downloaded.
    emit openSettingsRequested(QStringLiteral("advanced"));
    emit focusSettingRequested(QStringLiteral("ffmpeg_path"));
    qInfo().noquote() << "[media] fix: opened Settings -> Advanced (ffmpeg_path)";
    return true;
}

QString PreflightBridge::mediaReport() const
{
    return QStringLiteral("checked=%1 checking=%2 ready=%3 id=%4 runs=%5 state=%6 "
                          "path=%7 resolved=%8 | problem=%9 | detail=%10")
        .arg(m_mediaChecked ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_mediaHandle ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_mediaReady ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_mediaCheckId)
        .arg(m_mediaRuns)
        .arg(m_mediaState)
        .arg(m_mediaFfmpegPath.isEmpty() ? QStringLiteral("(auto)")
                                         : shortPath(m_mediaFfmpegPath))
        .arg(m_mediaResolvedPath.isEmpty() ? QStringLiteral("-")
                                           : shortPath(m_mediaResolvedPath))
        .arg(m_mediaProblem.isEmpty() ? QStringLiteral("-") : m_mediaProblem)
        .arg(m_mediaDetail.isEmpty() ? QStringLiteral("-") : m_mediaDetail);
}

QString PreflightBridge::takeError() const
{
    if (!m_lastErrorFn)
        return QString();
    const char *message = m_lastErrorFn();
    return message ? QString::fromUtf8(message) : QString();
}

bool PreflightBridge::start()
{
    return startWithConfig(buildConfig());
}

bool PreflightBridge::startWithConfig(const QString &configJson)
{
    if (!available()) {
        m_errorText = QStringLiteral("Pre-flight bridge unavailable");
        emit runChanged();
        return false;
    }
    if (m_handle) {
        m_errorText = QStringLiteral("a Pre-flight run is already active");
        emit runChanged();
        return false;
    }

    // The library validates the document. An empty string is a bad argument
    // and returns NULL (the caller sees the library's own message).
    const QJsonDocument document = QJsonDocument::fromJson(configJson.toUtf8());
    const QJsonObject object = document.object();

    QJsonObject safe = object;
    if (safe.contains(QStringLiteral("server"))) {
        safe.insert(QStringLiteral("server"),
                    safeServer(object.value(QStringLiteral("server")).toString()));
    }
    m_lastConfigJson = QString::fromUtf8(QJsonDocument(safe).toJson(QJsonDocument::Compact));
    m_configSummary = describeConfig(object);

    const QByteArray encoded = configJson.toUtf8();
    FerrousPreflight *handle =
        m_startFn(encoded.constData(), &PreflightBridge::notifyThunk, this);
    if (!handle) {
        m_errorText = takeError();
        if (m_errorText.isEmpty())
            m_errorText = QStringLiteral("the Pre-flight service rejected the config");
        m_state = QStringLiteral("idle");
        m_verdict = QStringLiteral("pending");
        qWarning().noquote() << "[preflight] start rejected:" << m_errorText;
        emit runChanged();
        return false;
    }

    m_handle = handle;
    m_state = QStringLiteral("running");
    m_verdict = QStringLiteral("pending");
    m_summary.clear();
    m_elapsedMs = 0;
    m_droppedEvents = 0;
    m_errorText.clear();
    m_clock.start();
    resetRows();
    m_pollTimer.start();
    qInfo().noquote() << "[preflight] run started |" << m_configSummary;
    emit runChanged();
    return true;
}

void PreflightBridge::notifyThunk(void *user)
{
    // Runs on the Rust worker: only post a queued wake-up.
    auto *self = static_cast<PreflightBridge *>(user);
    QMetaObject::invokeMethod(self, &PreflightBridge::wake, Qt::QueuedConnection);
}

void PreflightBridge::poll()
{
    if (!m_handle || !m_pollFn)
        return;

    FerrousPreflightEvent events[kMaxEventsPerPoll];
    std::memset(events, 0, sizeof(events));
    for (FerrousPreflightEvent &event : events)
        event.struct_size = sizeof(FerrousPreflightEvent);

    quint64 dropped = 0;
    const int count = m_pollFn(m_handle, events, kMaxEventsPerPoll, &dropped);
    if (dropped > 0)
        m_droppedEvents += static_cast<int>(dropped);

    if (count < 0) {
        m_errorText = takeError();
        if (m_errorText.isEmpty())
            m_errorText = QStringLiteral("event poll failed");
        finishRun(QStringLiteral("failed"));
        return;
    }

    for (int i = 0; i < count; ++i) {
        handleEvent(events[i]);
        if (!m_handle)
            break;
    }
}

void PreflightBridge::handleEvent(const FerrousPreflightEvent &event)
{
    switch (event.kind) {
    case FERROUS_PREFLIGHT_EVENT_STARTED:
        m_state = QStringLiteral("running");
        emit runChanged();
        break;
    case FERROUS_PREFLIGHT_EVENT_CHECK:
        {
            const QString id = QString::fromUtf8(event.id);
            for (int i = 0; i < m_rows.size(); ++i) {
                QVariantMap row = m_rows.at(i).toMap();
                if (row.value(QStringLiteral("id")).toString() != id)
                    continue;
                row.insert(QStringLiteral("status"), statusText(event.status));
                row.insert(QStringLiteral("detail"), QString::fromUtf8(event.message));
                m_rows[i] = row;
                emit rowsChanged();
                break;
            }
        }
        break;
    case FERROUS_PREFLIGHT_EVENT_DONE:
        m_verdict = statusText(event.status);
        {
            char *raw = nullptr;
            if (m_resultFn(m_handle, &raw) == FERROUS_PREFLIGHT_OK && raw) {
                const QString json = QString::fromUtf8(raw);
                m_stringFreeFn(raw);
                applyResult(json);
            }
        }
        finishRun(QStringLiteral("done"));
        break;
    case FERROUS_PREFLIGHT_EVENT_FAILED:
        m_errorText = QString::fromUtf8(event.message);
        m_verdict = QStringLiteral("fail");
        if (m_errorText.isEmpty())
            m_errorText = QStringLiteral("the Pre-flight run failed");
        finishRun(QStringLiteral("failed"));
        break;
    case FERROUS_PREFLIGHT_EVENT_CANCELLED:
        m_verdict = QStringLiteral("cancelled");
        finishRun(QStringLiteral("cancelled"));
        break;
    default:
        break;
    }
}

void PreflightBridge::applyResult(const QString &json)
{
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject())
        return;
    const QJsonObject root = document.object();

    const QString worst = root.value(QStringLiteral("worst")).toString();
    if (!worst.isEmpty())
        m_verdict = worst;
    m_summary = root.value(QStringLiteral("summary")).toObject().toVariantMap();
    m_elapsedMs = root.value(QStringLiteral("elapsed_ms")).toInt();

    const QJsonArray checks = root.value(QStringLiteral("checks")).toArray();
    QHash<QString, QVariantMap> byId;
    for (const QJsonValue &value : checks) {
        const QJsonObject check = value.toObject();
        const QVariantMap data = check.value(QStringLiteral("data")).toObject().toVariantMap();
        const QString id = check.value(QStringLiteral("id")).toString();
        byId.insert(id, QVariantMap{
            {QStringLiteral("id"), id},
            {QStringLiteral("label"), check.value(QStringLiteral("label")).toString()},
            {QStringLiteral("status"), check.value(QStringLiteral("status")).toString()},
            {QStringLiteral("detail"), check.value(QStringLiteral("detail")).toString()},
            {QStringLiteral("fix"), check.value(QStringLiteral("fix")).toVariant()},
            {QStringLiteral("fixAction"),
             check.value(QStringLiteral("fix_action")).toObject().toVariantMap()},
            {QStringLiteral("data"), data},
            {QStringLiteral("folder"), data.value(QStringLiteral("folder")).toString()},
        });
    }
    // Keep the advertised five rows in the mockup's order. The crate omits a check
    // it cannot run (ingest with no stream server), and replacing the seeded rows
    // with only the returned list silently dropped the "Streaming server" row while
    // the dialog still promised it. An omitted check stays visible as SKIPPED.
    QVariantList rows;
    const QVariantList seeds = m_rows;
    for (const QVariant &seedValue : seeds) {
        const QVariantMap seed = seedValue.toMap();
        const QString id = seed.value(QStringLiteral("id")).toString();
        auto found = byId.find(id);
        if (found != byId.end()) {
            rows.append(found.value());
            byId.erase(found);
            continue;
        }
        QVariantMap skipped = seed;
        skipped.insert(QStringLiteral("status"), QStringLiteral("skipped"));
        skipped.insert(QStringLiteral("detail"),
                       id == QLatin1String("ingest")
                           ? QStringLiteral("No stream server is configured, so ingest was not checked.")
                           : QStringLiteral("This check did not run."));
        rows.append(skipped);
    }
    // A check the crate adds that has no seed still appears, after the known five.
    for (auto it = byId.cbegin(); it != byId.cend(); ++it)
        rows.append(it.value());
    if (!rows.isEmpty()) {
        m_rows = rows;
        emit rowsChanged();
    }
    qInfo().noquote() << "[preflight] result: worst=" << m_verdict
                      << "| ok=" << m_summary.value(QStringLiteral("ok")).toInt()
                      << "warn=" << m_summary.value(QStringLiteral("warn")).toInt()
                      << "fail=" << m_summary.value(QStringLiteral("fail")).toInt()
                      << "|" << m_elapsedMs << "ms";
    emit resultChanged();
}

void PreflightBridge::finishRun(const QString &state)
{
    m_state = state;
    m_elapsedMs = m_clock.isValid() ? static_cast<int>(m_clock.elapsed()) : m_elapsedMs;
    m_pollTimer.stop();
    releaseHandle();
    emit runChanged();
    emit resultChanged();
}

void PreflightBridge::releaseHandle()
{
    if (!m_handle || m_freeing)
        return;
    m_freeing = true;
    FerrousPreflight *handle = m_handle;
    m_handle = nullptr;
    if (m_freeFn)
        m_freeFn(handle);
    m_freeing = false;
    emit runChanged();
}

void PreflightBridge::stop()
{
    if (m_handle) {
        if (m_cancelFn)
            m_cancelFn(m_handle);
        releaseHandle();
    }
    m_pollTimer.stop();
    if (m_state == QLatin1String("running"))
        m_state = QStringLiteral("cancelled");
    emit runChanged();
}

bool PreflightBridge::applyFix(int index)
{
    if (index < 0 || index >= m_rows.size())
        return false;
    const QVariantMap row = m_rows.at(index).toMap();
    const QVariantMap action = row.value(QStringLiteral("fixAction")).toMap();
    const QString act = action.value(QStringLiteral("action")).toString();
    const QString tab = action.value(QStringLiteral("tab")).toString();
    const QString setting = action.value(QStringLiteral("setting")).toString();

    if (act == QLatin1String("browse_file") || act == QLatin1String("open_settings")) {
        if (!tab.isEmpty())
            emit openSettingsRequested(tab);
        if (!setting.isEmpty())
            emit focusSettingRequested(setting);
        return true;
    }

    // The library has no action for some rows; these are still safe, explicit
    // destinations rather than guesses.
    const QString id = row.value(QStringLiteral("id")).toString();
    if (id == QLatin1String("disk")) {
        emit openSettingsRequested(QStringLiteral("recording"));
        emit focusSettingRequested(QStringLiteral("record.folder"));
        return true;
    }
    if (id == QLatin1String("ingest")) {
        emit openSettingsRequested(QStringLiteral("stream"));
        emit focusSettingRequested(QStringLiteral("stream.server"));
        return true;
    }
    if (id == QLatin1String("ffmpeg")) {
        emit openSettingsRequested(QStringLiteral("advanced"));
        emit focusSettingRequested(QStringLiteral("ffmpeg_path"));
        return true;
    }
    if (id == QLatin1String("encoders")) {
        emit openSettingsRequested(QStringLiteral("stream"));
        emit focusSettingRequested(QStringLiteral("stream.encoder.encoder"));
        return true;
    }
    return false;
}

bool PreflightBridge::openFolderForRow(int index)
{
    if (index < 0 || index >= m_rows.size())
        return false;
    const QString folder = m_rows.at(index).toMap().value(QStringLiteral("folder")).toString();
    if (folder.trimmed().isEmpty())
        return false;
    return QDesktopServices::openUrl(QUrl::fromLocalFile(folder));
}

QString PreflightBridge::report() const
{
    QStringList statuses;
    for (const QVariant &value : m_rows) {
        const QVariantMap row = value.toMap();
        statuses << QStringLiteral("%1=%2").arg(row.value(QStringLiteral("id")).toString(),
                                               row.value(QStringLiteral("status")).toString());
    }
    return QStringLiteral("available=%1 | path=%2 | ABI=%3 | version=%4 | state=%5 | "
                          "verdict=%6 | handle=%7 | dropped=%8 | rows=[%9]")
        .arg(available() ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_libraryPath.isEmpty() ? QStringLiteral("-") : shortPath(m_libraryPath))
        .arg(m_abiVersionText.isEmpty() ? QStringLiteral("-") : m_abiVersionText)
        .arg(m_versionString.isEmpty() ? QStringLiteral("-") : m_versionString)
        .arg(m_state)
        .arg(m_verdict)
        .arg(m_handle ? QStringLiteral("live") : QStringLiteral("freed"))
        .arg(m_droppedEvents)
        .arg(statuses.join(QStringLiteral(", ")));
}
