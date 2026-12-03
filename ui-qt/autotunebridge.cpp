#include "autotunebridge.h"

#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QMetaObject>

namespace {

constexpr int kPollMs = 33; // ~30 Hz, while a run is active
constexpr int kMaxEventsPerPoll = 16;
constexpr int kMaxErrorMessage = 800;

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString numberText(double value, int decimals = 1)
{
    if (!qIsFinite(value))
        return QStringLiteral("-");
    return QString::number(value, 'f', decimals);
}

QString jsonString(const QJsonObject &object, const char *key)
{
    return object.value(QLatin1String(key)).toString();
}

double jsonNumber(const QJsonObject &object, const char *key, double fallback = 0.0)
{
    const QJsonValue value = object.value(QLatin1String(key));
    return value.isDouble() ? value.toDouble() : fallback;
}

QString resolutionText(const QJsonObject &object)
{
    const int width = static_cast<int>(jsonNumber(object, "width"));
    const int height = static_cast<int>(jsonNumber(object, "height"));
    if (width <= 0 || height <= 0)
        return QStringLiteral("-");
    return QStringLiteral("%1x%2").arg(width).arg(height);
}

QString qualityText(const QJsonObject &object)
{
    const double value = jsonNumber(object, "quality_value");
    const double target = jsonNumber(object, "quality_target");
    QString metric = jsonString(object, "quality_metric").toUpper();
    if (metric.isEmpty())
        metric = QStringLiteral("QUALITY");
    if (value <= 0.0)
        return QStringLiteral("-");
    return QStringLiteral("%1 %2 / %3")
        .arg(metric)
        .arg(numberText(value, 1))
        .arg(numberText(target, 1));
}

QString bitrateText(const QJsonObject &object)
{
    double kbps = jsonNumber(object, "measured_bitrate_kbps");
    if (kbps <= 0.0)
        kbps = jsonNumber(object, "bitrate_kbps");
    if (kbps <= 0.0)
        return QStringLiteral("-");
    return QStringLiteral("%1 kbps").arg(numberText(kbps, 0));
}

} // namespace

AutotuneBridge::AutotuneBridge(EngineBridge *engine, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
{
    m_pollTimer.setInterval(kPollMs);
    m_pollTimer.setTimerType(Qt::CoarseTimer);
    connect(&m_pollTimer, &QTimer::timeout, this, &AutotuneBridge::poll);
    connect(this, &AutotuneBridge::wake, this, &AutotuneBridge::poll,
            Qt::QueuedConnection);

    if (m_engine) {
        connect(m_engine, &EngineBridge::eventLogged, this,
                &AutotuneBridge::onEngineEvent);
        connect(m_engine, &EngineBridge::statusChanged, this,
                [this]() { emit applyChanged(); });
    }

    loadLibrary();
}

AutotuneBridge::~AutotuneBridge()
{
    m_pollTimer.stop();
    // ferrous_autotune_free cancels and waits up to ~3 s for the worker; after
    // it returns the notify callback is never called again, so the queued
    // wake() that may already be in the event queue is harmless.
    releaseHandle();
}

bool AutotuneBridge::available() const
{
    return m_abiOk && m_abiVersionFn && m_stringFreeFn && m_lastErrorFn && m_defaultConfigFn
        && m_startFn && m_cancelFn && m_freeFn && m_stateFn && m_pollFn && m_resultFn;
}

QString AutotuneBridge::phaseText() const
{
    if (m_phaseTotal > 0) {
        const QString detail = m_phaseLabel.isEmpty() ? QString()
                                                      : QStringLiteral(" - ") + m_phaseLabel;
        return QStringLiteral("%1 %2/%3%4")
            .arg(m_phase)
            .arg(m_phaseDone + 1)
            .arg(m_phaseTotal)
            .arg(detail);
    }
    if (!m_phaseLabel.isEmpty() && m_phase == QLatin1String("ENCODING"))
        return m_phase + QStringLiteral(" - ") + m_phaseLabel;
    return m_phase;
}

void AutotuneBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_AUTOTUNE_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_autotune_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_autotune_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_autotune_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_autotune_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_autotune_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        // A late queued wake must never jump into an unloaded module.
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[autotune] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_autotune_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-autotune-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[autotune] library not found; Auto-tune disabled";
        return;
    }

    m_abiVersionFn = resolveAs<quint32 (*)()>(m_library, "ferrous_autotune_abi_version");
    m_versionStringFn =
        resolveAs<const char *(*)()>(m_library, "ferrous_autotune_version_string");
    m_stringFreeFn = resolveAs<void (*)(char *)>(m_library, "ferrous_autotune_string_free");
    m_lastErrorFn = resolveAs<char *(*)()>(m_library, "ferrous_autotune_last_error");
    m_defaultConfigFn =
        resolveAs<qint32 (*)(char **)>(m_library, "ferrous_autotune_default_config_json");
    m_startFn = resolveAs<FerrousAutotune *(*)(const char *, FerrousAutotuneNotifyFn, void *)>(
        m_library, "ferrous_autotune_start");
    m_cancelFn =
        resolveAs<qint32 (*)(FerrousAutotune *)>(m_library, "ferrous_autotune_cancel");
    m_freeFn = resolveAs<void (*)(FerrousAutotune *)>(m_library, "ferrous_autotune_free");
    m_stateFn =
        resolveAs<qint32 (*)(FerrousAutotune *)>(m_library, "ferrous_autotune_state");
    m_pollFn = resolveAs<qint32 (*)(FerrousAutotune *, FerrousAutotuneEvent *, quint32)>(
        m_library, "ferrous_autotune_poll_event");
    m_resultFn =
        resolveAs<qint32 (*)(FerrousAutotune *, char **)>(m_library,
                                                          "ferrous_autotune_result_json");

    if (!m_abiVersionFn || !m_stringFreeFn || !m_lastErrorFn) {
        m_detail = QStringLiteral("Auto-tune DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[autotune]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersionFn();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_AUTOTUNE_ABI_VERSION) {
        m_detail = QStringLiteral("Auto-tune ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_AUTOTUNE_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[autotune]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_defaultConfigFn)
        missing << QStringLiteral("default_config_json");
    if (!m_startFn)
        missing << QStringLiteral("start");
    if (!m_cancelFn)
        missing << QStringLiteral("cancel");
    if (!m_freeFn)
        missing << QStringLiteral("free");
    if (!m_stateFn)
        missing << QStringLiteral("state");
    if (!m_pollFn)
        missing << QStringLiteral("poll_event");
    if (!m_resultFn)
        missing << QStringLiteral("result_json");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Auto-tune DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[autotune]" << m_detail;
        return;
    }

    m_versionString =
        m_versionStringFn ? QString::fromUtf8(m_versionStringFn()) : QStringLiteral("unknown");

    // The default document is the dialog's starting point: every field is
    // valid and can be passed straight back to start(). The base object keeps
    // the library's recording defaults; the advanced form overrides only rate
    // control and quality.
    char *raw = nullptr;
    if (m_defaultConfigFn(&raw) == FERROUS_AUTOTUNE_OK && raw) {
        const QJsonDocument document = QJsonDocument::fromJson(QByteArray(raw));
        m_stringFreeFn(raw);
        if (document.isObject()) {
            m_defaultConfig = document.object().toVariantMap();
            const QJsonObject object = document.object();
            m_configWidth = object.value(QStringLiteral("width")).toInt(m_configWidth);
            m_configHeight = object.value(QStringLiteral("height")).toInt(m_configHeight);
            m_configFps = object.value(QStringLiteral("fps")).toInt(m_configFps);
            m_configClipSecs = object.value(QStringLiteral("clip_secs")).toDouble(m_configClipSecs);
            m_configHeadroom = object.value(QStringLiteral("headroom")).toDouble(m_configHeadroom);
            m_configBudgetSecs =
                object.value(QStringLiteral("time_budget_secs")).toDouble(m_configBudgetSecs);
            const QJsonObject base = object.value(QStringLiteral("base")).toObject();
            if (base.contains(QStringLiteral("rate_control")))
                m_configRateControl =
                    base.value(QStringLiteral("rate_control")).toString(m_configRateControl);
            if (base.contains(QStringLiteral("quality")))
                m_configQuality = base.value(QStringLiteral("quality")).toInt(m_configQuality);
        }
    }

    m_abiOk = true;
    qInfo().noquote() << "[autotune] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString
                      << "| default:" << m_configWidth << "x" << m_configHeight << "@"
                      << m_configFps << "fps |" << m_configRateControl
                      << "quality" << m_configQuality;
}

QString AutotuneBridge::takeError() const
{
    if (!m_lastErrorFn)
        return QString();
    char *message = m_lastErrorFn();
    if (!message)
        return QString();
    const QString text = QString::fromUtf8(message);
    m_stringFreeFn(message);
    return text;
}

QString AutotuneBridge::report() const
{
    return QStringLiteral("available=%1 | path=%2 | ABI=%3 | version=%4 | poll=%5 Hz | "
                          "phase=%6 | running=%7 | progress=%8 | handle=%9")
        .arg(available() ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_libraryPath.isEmpty() ? QStringLiteral("-") : shortPath(m_libraryPath))
        .arg(m_abiVersionText.isEmpty() ? QStringLiteral("-") : m_abiVersionText)
        .arg(m_versionString.isEmpty() ? QStringLiteral("-") : m_versionString)
        .arg(pollHz())
        .arg(m_phase)
        .arg(m_running ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(numberText(m_progress, 2))
        .arg(m_handle ? QStringLiteral("live") : QStringLiteral("freed"));
}

QString AutotuneBridge::resultReport() const
{
    return QStringLiteral("chosen=%1 | encoder=%2 | %3@%4 | bitrate=%5 | quality=%6 | "
                          "rows=%7 | warnings=%8 | runtime=%9 s | enabled=%10")
        .arg(m_chosen.value(QStringLiteral("label"), QStringLiteral("-")).toString())
        .arg(m_chosen.value(QStringLiteral("encoder"), QStringLiteral("-")).toString())
        .arg(m_chosen.value(QStringLiteral("resolution"), QStringLiteral("-")).toString())
        .arg(m_chosen.value(QStringLiteral("fps"), 0).toInt())
        .arg(m_chosen.value(QStringLiteral("bitrate"), QStringLiteral("-")).toString())
        .arg(m_chosen.value(QStringLiteral("quality"), QStringLiteral("-")).toString())
        .arg(m_rows.size())
        .arg(m_warnings.size())
        .arg(numberText(m_runtimeSecs, 2))
        .arg(m_result.value(QStringLiteral("enabled")).toBool() ? QStringLiteral("yes")
                                                               : QStringLiteral("no"));
}

QString AutotuneBridge::configJson() const
{    QJsonObject config;
    config.insert(QStringLiteral("enabled"), true);
    config.insert(QStringLiteral("width"), m_configWidth);
    config.insert(QStringLiteral("height"), m_configHeight);
    config.insert(QStringLiteral("fps"), m_configFps);
    config.insert(QStringLiteral("clip_secs"), m_configClipSecs);
    config.insert(QStringLiteral("headroom"), m_configHeadroom);
    config.insert(QStringLiteral("time_budget_secs"), m_configBudgetSecs);

    QJsonObject base = QJsonObject::fromVariantMap(
        m_defaultConfig.value(QStringLiteral("base")).toMap());
    base.insert(QStringLiteral("rate_control"), m_configRateControl);
    base.insert(QStringLiteral("quality"), m_configQuality);
    config.insert(QStringLiteral("base"), base);

    return QString::fromUtf8(QJsonDocument(config).toJson(QJsonDocument::Compact));
}

void AutotuneBridge::setConfigWidth(int value)
{
    value = qBound(320, value, 7680);
    if (value == m_configWidth)
        return;
    m_configWidth = value;
    emit configChanged();
}

void AutotuneBridge::setConfigHeight(int value)
{
    value = qBound(180, value, 4320);
    if (value == m_configHeight)
        return;
    m_configHeight = value;
    emit configChanged();
}

void AutotuneBridge::setConfigFps(int value)
{
    value = qBound(1, value, 240);
    if (value == m_configFps)
        return;
    m_configFps = value;
    emit configChanged();
}

void AutotuneBridge::setConfigClipSecs(qreal value)
{
    value = qBound(0.5, value, 60.0);
    if (qFuzzyCompare(value, m_configClipSecs))
        return;
    m_configClipSecs = value;
    emit configChanged();
}

void AutotuneBridge::setConfigHeadroom(qreal value)
{
    value = qBound(1.0, value, 4.0);
    if (qFuzzyCompare(value, m_configHeadroom))
        return;
    m_configHeadroom = value;
    emit configChanged();
}

void AutotuneBridge::setConfigBudgetSecs(qreal value)
{
    value = qBound(10.0, value, 300.0);
    if (qFuzzyCompare(value, m_configBudgetSecs))
        return;
    m_configBudgetSecs = value;
    emit configChanged();
}

void AutotuneBridge::setConfigRateControl(const QString &value)
{
    const QString lower = value.toLower();
    if (lower != QStringLiteral("cbr") && lower != QStringLiteral("vbr")
        && lower != QStringLiteral("quality") && lower != QStringLiteral("cqp")) {
        return;
    }
    if (lower == m_configRateControl)
        return;
    m_configRateControl = lower;
    emit configChanged();
}

void AutotuneBridge::setConfigQuality(int value)
{
    value = qBound(1, value, 51);
    if (value == m_configQuality)
        return;
    m_configQuality = value;
    emit configChanged();
}

void AutotuneBridge::resetResult()
{
    m_result.clear();
    m_chosen.clear();
    m_rows.clear();
    m_warnings.clear();
    m_runtimeSecs = 0.0;
    m_droppedEvents = 0;
    m_applyPending = false;
    m_applyState = QStringLiteral("idle");
    m_applyText.clear();
    emit resultChanged();
    emit applyChanged();
}

bool AutotuneBridge::start()
{
    return startWithConfig(configJson());
}

bool AutotuneBridge::startWithConfig(const QString &json)
{
    if (!available()) {
        setError(m_detail.isEmpty() ? QStringLiteral("Auto-tune bridge unavailable")
                                    : m_detail);
        return false;
    }
    if (m_running || m_handle) {
        setError(QStringLiteral("an auto-tune is already running"));
        return false;
    }

    const QByteArray document = json.trimmed().isEmpty() ? QByteArrayLiteral("{}")
                                                         : json.trimmed().toUtf8();
    // start() validates the document on this thread and returns at once; a
    // rejected config leaves the previous result and every visible state alone.
    FerrousAutotune *handle =
        m_startFn(document.constData(), &AutotuneBridge::notifyThunk, this);
    if (!handle) {
        const QString message = takeError();
        setError(message.isEmpty() ? QStringLiteral("start rejected the config") : message);
        qWarning().noquote() << "[autotune] start rejected:" << m_errorText;
        return false;
    }

    m_handle = handle;
    resetResult();
    m_errorText.clear();
    m_running = true;
    m_progress = -1.0;
    m_phase = QStringLiteral("STARTING");
    m_phaseKind = 0;
    m_phaseDone = 0;
    m_phaseTotal = 0;
    m_phaseLabel.clear();
    m_statusText = QStringLiteral("Starting the sweep…");
    m_elapsedMs = 0;
    m_lastEmittedElapsed = -1;
    m_clock.start();
    m_pollTimer.start();

    qInfo().noquote() << "[autotune] start" << QString::fromUtf8(document);
    emit runChanged();
    return true;
}

bool AutotuneBridge::cancel()
{
    if (!m_handle || !m_running) {
        qInfo().noquote() << "[autotune] cancel ignored: no run in flight";
        return false;
    }
    const qint32 code = m_cancelFn(m_handle);
    if (code != FERROUS_AUTOTUNE_OK) {
        qWarning().noquote() << "[autotune] cancel returned" << code;
        return false;
    }
    m_statusText = QStringLiteral("Cancelling after the step in flight…");
    qInfo().noquote() << "[autotune] cancel requested; waiting for CANCELLED";
    emit runChanged();
    return true;
}

void AutotuneBridge::dialogClosed()
{
    if (m_running) {
        qInfo().noquote() << "[autotune] dialog closed while running; cancelling";
        cancel();
    } else {
        qInfo().noquote() << "[autotune] dialog closed; no run in flight (handle live:"
                          << (m_handle != nullptr) << ")";
    }
}

void AutotuneBridge::discardResult()
{
    if (m_running)
        return;
    resetResult();
    m_phase = QStringLiteral("IDLE");
    m_progress = -1.0;
    m_phaseKind = 0;
    m_phaseDone = 0;
    m_phaseTotal = 0;
    m_phaseLabel.clear();
    m_statusText = QStringLiteral("Not measured yet");
    m_errorText.clear();
    m_elapsedMs = 0;
    qInfo().noquote() << "[autotune] result discarded";
    emit runChanged();
}

bool AutotuneBridge::engineReady() const
{
    if (m_verifyEngineReadyValid)
        return m_verifyEngineReady;
    return m_engine && m_engine->running() && m_engine->ready();
}

bool AutotuneBridge::canApply() const
{
    return !m_chosen.isEmpty() && !m_running && engineReady();
}

void AutotuneBridge::setApplyState(const QString &state, const QString &text)
{
    if (state == m_applyState && text == m_applyText)
        return;
    m_applyState = state;
    m_applyText = text;
    emit applyChanged();
}

QJsonObject AutotuneBridge::recommendationPatch() const
{
    QJsonObject patch;
    const QJsonObject encoder = m_chosen.value(QStringLiteral("settings")).toJsonObject();
    if (encoder.isEmpty())
        return patch;

    QJsonObject stream;
    stream.insert(QStringLiteral("encoder"), encoder);
    patch.insert(QStringLiteral("stream"), stream);

    QJsonObject record;
    record.insert(QStringLiteral("encoder"), encoder);
    record.insert(QStringLiteral("same_as_stream"), false);
    patch.insert(QStringLiteral("record"), record);

    const int width = static_cast<int>(m_chosen.value(QStringLiteral("width")).toDouble());
    const int height = static_cast<int>(m_chosen.value(QStringLiteral("height")).toDouble());
    const int fps = static_cast<int>(m_chosen.value(QStringLiteral("fps")).toDouble());
    QJsonObject video;
    if (width > 0 && height > 0) {
        video.insert(QStringLiteral("output_width"), width);
        video.insert(QStringLiteral("output_height"), height);
    }
    if (fps > 0)
        video.insert(QStringLiteral("fps"), fps);
    if (!video.isEmpty())
        patch.insert(QStringLiteral("video"), video);
    return patch;
}

QString AutotuneBridge::applyPatchForVerify() const
{
    if (!m_verifyMode)
        return QString();
    const QJsonObject patch = recommendationPatch();
    if (patch.isEmpty())
        return QStringLiteral("error: no recommendation/settings");
    return QString::fromUtf8(QJsonDocument(patch).toJson(QJsonDocument::Compact));
}

bool AutotuneBridge::applyRecommended()
{
    if (!available()) {
        setError(QStringLiteral("Auto-tune bridge unavailable"));
        return false;
    }
    if (m_running) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: a sweep is still running"));
        qWarning().noquote() << "[autotune] apply refused: sweep in flight";
        return false;
    }
    if (m_chosen.isEmpty()) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: there is no recommendation to apply"));
        qWarning().noquote() << "[autotune] apply refused: no chosen candidate";
        return false;
    }
    if (!engineReady()) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: the engine is not running"));
        qWarning().noquote() << "[autotune] apply refused: engine not running";
        return false;
    }

    // The ABI takes a whole settings document. Start from the engine's own
    // current document (never a bare patch: missing fields would fall back to
    // serde defaults and clobber unrelated settings), then merge the stream,
    // record and video sections from the recommendation - the same fields the
    // egui Setup wizard applies.
    const QString current = m_engine->settingsJson();
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(current.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        setApplyState(QStringLiteral("failed"),
                      QStringLiteral("Could not read the engine settings document"));
        qWarning().noquote() << "[autotune] apply failed: settings_json"
                             << parseError.errorString();
        return false;
    }

    const QJsonObject patch = recommendationPatch();
    if (patch.isEmpty()) {
        setApplyState(QStringLiteral("failed"),
                      QStringLiteral("The recommendation has no encoder settings"));
        qWarning().noquote() << "[autotune] apply failed: chosen.settings missing";
        return false;
    }

    QJsonObject settings = document.object();
    const QStringList sections = { QStringLiteral("stream"), QStringLiteral("record"),
                                   QStringLiteral("video") };
    for (const QString &section : sections) {
        if (!patch.contains(section))
            continue;
        QJsonObject merged = settings.value(section).toObject();
        const QJsonObject values = patch.value(section).toObject();
        for (auto it = values.constBegin(); it != values.constEnd(); ++it)
            merged.insert(it.key(), it.value());
        settings.insert(section, merged);
    }

    m_applyPending = true;
    setApplyState(QStringLiteral("applying"),
                  QStringLiteral("Applying %1…").arg(m_chosen.value(QStringLiteral("label"))
                                                        .toString()));
    const QByteArray patchBytes = QJsonDocument(settings).toJson(QJsonDocument::Compact);
    qInfo().noquote() << "[autotune] applying recommendation:"
                      << m_chosen.value(QStringLiteral("label")).toString()
                      << m_chosen.value(QStringLiteral("encoder")).toString()
                      << "| document" << patchBytes.size() << "bytes"
                      << "| async (waiting for settings_applied)";
    // Parser + queue only; the worker does the heavy part.
    m_engine->applySettingsAsync(QString::fromUtf8(patchBytes));
    return true;
}

void AutotuneBridge::onEngineEvent(const QString &kind, const QString &message, bool error)
{
    if (!m_applyPending)
        return;
    if (kind == QStringLiteral("settings_applied")) {
        m_applyPending = false;
        setApplyState(QStringLiteral("applied"),
                      QStringLiteral("Applied %1 (engine confirmed)")
                          .arg(m_chosen.value(QStringLiteral("label")).toString()));
        qInfo().noquote() << "[autotune] apply completed (settings_applied)";
    } else if (kind == QStringLiteral("settings_failed")) {
        m_applyPending = false;
        setApplyState(QStringLiteral("failed"),
                      message.isEmpty() ? QStringLiteral("Engine rejected the settings")
                                        : message);
        qWarning().noquote() << "[autotune] apply failed (settings_failed):" << message;
    } else if (error) {
        m_applyPending = false;
        setApplyState(QStringLiteral("failed"), message);
    }
}

void AutotuneBridge::notifyThunk(void *user)
{
    // WORKER THREAD. Post only: no Qt object access, no locks, no free().
    auto *self = static_cast<AutotuneBridge *>(user);
    QMetaObject::invokeMethod(self, &AutotuneBridge::wake, Qt::QueuedConnection);
}

QString AutotuneBridge::phaseForKind(quint32 kind) const
{
    switch (kind) {
    case FERROUS_AUTOTUNE_EV_PROBING:
        return QStringLiteral("PROBING");
    case FERROUS_AUTOTUNE_EV_PREPARING:
        return QStringLiteral("PREPARING");
    case FERROUS_AUTOTUNE_EV_ENCODING:
        return QStringLiteral("ENCODING");
    case FERROUS_AUTOTUNE_EV_MEASURING:
        return QStringLiteral("MEASURING");
    case FERROUS_AUTOTUNE_EV_VERIFYING:
        return QStringLiteral("VERIFYING");
    case FERROUS_AUTOTUNE_EV_DONE:
        return QStringLiteral("DONE");
    case FERROUS_AUTOTUNE_EV_FAILED:
        return QStringLiteral("FAILED");
    case FERROUS_AUTOTUNE_EV_CANCELLED:
        return QStringLiteral("CANCELLED");
    default:
        return QStringLiteral("RUNNING");
    }
}

QString AutotuneBridge::statusForEvent(const FerrousAutotuneEvent &event) const
{
    switch (event.kind) {
    case FERROUS_AUTOTUNE_EV_PROBING:
        return QStringLiteral("Probing FFmpeg and the hardware encoders…");
    case FERROUS_AUTOTUNE_EV_PREPARING:
        return QStringLiteral("Building the lossless reference clip…");
    case FERROUS_AUTOTUNE_EV_ENCODING:
        return QStringLiteral("Encoding %1 (%2 of %3)")
            .arg(m_phaseLabel)
            .arg(event.done + 1)
            .arg(event.total);
    case FERROUS_AUTOTUNE_EV_MEASURING:
        return QStringLiteral("Measuring quality (%1 of %2)")
            .arg(event.done + 1)
            .arg(event.total);
    case FERROUS_AUTOTUNE_EV_VERIFYING:
        return QStringLiteral("Verifying the finalists at real time…");
    case FERROUS_AUTOTUNE_EV_DONE:
        return QStringLiteral("Recommendation ready");
    case FERROUS_AUTOTUNE_EV_FAILED:
        return QStringLiteral("The sweep failed");
    case FERROUS_AUTOTUNE_EV_CANCELLED:
        return QStringLiteral("Cancelled");
    default:
        return QStringLiteral("Running…");
    }
}

void AutotuneBridge::applyProgressEvent(quint32 kind, quint32 done, quint32 total,
                                        const QString &label)
{
    m_phase = phaseForKind(kind);
    m_phaseKind = static_cast<int>(kind);
    m_phaseDone = static_cast<int>(done);
    m_phaseTotal = static_cast<int>(total);
    m_phaseLabel = label;

    FerrousAutotuneEvent event{};
    event.kind = kind;
    event.done = done;
    event.total = total;
    event.text = nullptr;
    m_statusText = statusForEvent(event);

    switch (kind) {
    case FERROUS_AUTOTUNE_EV_PROBING:
    case FERROUS_AUTOTUNE_EV_PREPARING:
        m_progress = -1.0;
        break;
    case FERROUS_AUTOTUNE_EV_ENCODING:
    case FERROUS_AUTOTUNE_EV_MEASURING:
        m_progress = total > 0 ? qBound(0.0, (done + 0.5) / static_cast<qreal>(total), 1.0)
                               : -1.0;
        break;
    case FERROUS_AUTOTUNE_EV_VERIFYING:
        m_progress = -1.0;
        break;
    default:
        m_progress = -1.0;
        break;
    }
    emit runChanged();
}

void AutotuneBridge::poll()
{
    if (!m_handle)
        return;

    int dropped = 0;
    for (;;) {
        FerrousAutotuneEvent events[kMaxEventsPerPoll] = {};
        const qint32 count = m_pollFn(m_handle, events, kMaxEventsPerPoll);
        if (count <= 0)
            break;
        for (qint32 i = 0; i < count; ++i) {
            dropped += static_cast<int>(events[i].dropped);
            handleEvent(events[i]);
            if (events[i].text)
                m_stringFreeFn(events[i].text);
            if (!m_handle) {
                // Terminal event: nothing follows it in this run.
                for (qint32 j = i + 1; j < count; ++j) {
                    if (events[j].text)
                        m_stringFreeFn(events[j].text);
                }
                break;
            }
        }
        if (!m_handle)
            break;
    }
    if (dropped > 0) {
        m_droppedEvents += dropped;
        qWarning().noquote() << "[autotune] progress events dropped:" << dropped
                             << "| total" << m_droppedEvents;
    }

    if (m_running) {
        const qint64 elapsed = m_clock.elapsed();
        if (elapsed / 100 != m_lastEmittedElapsed) {
            m_lastEmittedElapsed = elapsed / 100;
            emit runChanged();
        }
    }
}

void AutotuneBridge::handleEvent(const FerrousAutotuneEvent &event)
{
    const QString text = event.text ? QString::fromUtf8(event.text) : QString();

    switch (event.kind) {
    case FERROUS_AUTOTUNE_EV_PROBING:
    case FERROUS_AUTOTUNE_EV_PREPARING:
    case FERROUS_AUTOTUNE_EV_ENCODING:
    case FERROUS_AUTOTUNE_EV_MEASURING:
    case FERROUS_AUTOTUNE_EV_VERIFYING:
        applyProgressEvent(event.kind, event.done, event.total, text);
        return;

    case FERROUS_AUTOTUNE_EV_DONE: {
        if (text.trimmed().isEmpty() && m_handle && m_resultFn) {
            // The DONE event always carries the result; this is only a fallback
            // for a truncated UTF-8 conversion.
            char *raw = nullptr;
            if (m_resultFn(m_handle, &raw) == FERROUS_AUTOTUNE_OK && raw) {
                applyResultJson(QByteArray(raw));
                m_stringFreeFn(raw);
            }
        } else {
            applyResultJson(text.toUtf8());
        }
        finish(m_clock.elapsed());
        m_phase = QStringLiteral("DONE");
        m_progress = 1.0;
        m_statusText = QStringLiteral("Recommendation ready in %1 s")
                           .arg(numberText(m_elapsedMs / 1000.0, 1));
        m_applyState = QStringLiteral("idle");
        m_applyText.clear();
        qInfo().noquote() << "[autotune] done in" << m_elapsedMs << "ms"
                          << "| chosen:"
                          << m_chosen.value(QStringLiteral("label")).toString()
                          << m_chosen.value(QStringLiteral("encoder")).toString()
                          << "| runtime:" << numberText(m_runtimeSecs, 2) << "s"
                          << "| rows:" << m_rows.size()
                          << "| warnings:" << m_warnings.size();
        emit resultChanged();
        emit applyChanged();
        emit runChanged();
        return;
    }

    case FERROUS_AUTOTUNE_EV_FAILED:
        m_errorText = text.isEmpty() ? QStringLiteral("the sweep failed") : text;
        finish(m_clock.elapsed());
        m_phase = QStringLiteral("FAILED");
        m_progress = -1.0;
        m_statusText = QStringLiteral("Sweep failed after %1 s")
                           .arg(numberText(m_elapsedMs / 1000.0, 1));
        qWarning().noquote() << "[autotune] failed:" << m_errorText;
        emit runChanged();
        return;

    case FERROUS_AUTOTUNE_EV_CANCELLED:
        finish(m_clock.elapsed());
        m_phase = QStringLiteral("CANCELLED");
        m_progress = -1.0;
        m_statusText = QStringLiteral("Cancelled after %1 s")
                           .arg(numberText(m_elapsedMs / 1000.0, 1));
        qInfo().noquote() << "[autotune] cancelled after" << m_elapsedMs << "ms";
        emit runChanged();
        return;

    default:
        qWarning().noquote() << "[autotune] unknown event kind" << event.kind;
        return;
    }
}

void AutotuneBridge::finish(qint64 elapsed)
{
    m_elapsedMs = elapsed;
    m_running = false;
    m_pollTimer.stop();
    releaseHandle();
    // The terminal branch sets phase/status/progress after this call and emits
    // runChanged once, so QML never sees a stale STARTING row.
}

void AutotuneBridge::releaseHandle()
{
    if (!m_handle)
        return;
    if (m_freeFn)
        m_freeFn(m_handle); // cancel + bounded join; never called from notify
    m_handle = nullptr;
}

void AutotuneBridge::applyResultJson(const QByteArray &json)
{
    m_result.clear();
    m_chosen.clear();
    m_rows.clear();
    m_warnings.clear();

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(json, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        qWarning().noquote() << "[autotune] result JSON parse failed:"
                             << parseError.errorString();
        return;
    }

    const QJsonObject object = document.object();
    m_result = object.toVariantMap();
    m_runtimeSecs = jsonNumber(object, "runtime_secs");

    const QJsonObject chosen = object.value(QStringLiteral("chosen")).toObject();
    if (!chosen.isEmpty()) {
        QVariantMap mapped;
        mapped.insert(QStringLiteral("label"), jsonString(chosen, "label"));
        mapped.insert(QStringLiteral("encoder"), jsonString(chosen, "encoder"));
        mapped.insert(QStringLiteral("codec"), jsonString(chosen, "codec"));
        mapped.insert(QStringLiteral("vendor"), jsonString(chosen, "vendor"));
        mapped.insert(QStringLiteral("rateControl"), jsonString(chosen, "rate_control"));
        mapped.insert(QStringLiteral("qualitySetting"),
                      jsonString(chosen, "quality_setting"));
        mapped.insert(QStringLiteral("width"),
                      static_cast<int>(jsonNumber(chosen, "width")));
        mapped.insert(QStringLiteral("height"),
                      static_cast<int>(jsonNumber(chosen, "height")));
        mapped.insert(QStringLiteral("resolution"), resolutionText(chosen));
        mapped.insert(QStringLiteral("fps"),
                      static_cast<int>(jsonNumber(chosen, "target_fps")));
        mapped.insert(QStringLiteral("achievedFps"), numberText(jsonNumber(chosen, "achieved_fps"), 1));
        mapped.insert(QStringLiteral("speedX"), numberText(jsonNumber(chosen, "speed_x"), 2));
        mapped.insert(QStringLiteral("headroom"), numberText(jsonNumber(chosen, "headroom"), 2));
        mapped.insert(QStringLiteral("firstPacketMs"),
                      static_cast<int>(jsonNumber(chosen, "first_packet_ms")));
        mapped.insert(QStringLiteral("droppedFrames"),
                      static_cast<int>(jsonNumber(chosen, "dropped_frames_realtime")));
        mapped.insert(QStringLiteral("bitrate"), bitrateText(chosen));
        mapped.insert(QStringLiteral("quality"), qualityText(chosen));
        mapped.insert(QStringLiteral("qualityMetric"), jsonString(chosen, "quality_metric"));
        QStringList rationale;
        const QJsonArray reasons = chosen.value(QStringLiteral("rationale")).toArray();
        for (const QJsonValue &reason : reasons) {
            if (reason.isString() && !reason.toString().isEmpty())
                rationale << reason.toString();
        }
        mapped.insert(QStringLiteral("rationale"), rationale.join(QStringLiteral("\n")));
        mapped.insert(QStringLiteral("settings"),
                      chosen.value(QStringLiteral("settings")).toObject().toVariantMap());
        m_chosen = mapped;
    }

    const QJsonArray candidates = object.value(QStringLiteral("candidates")).toArray();
    for (const QJsonValue &value : candidates) {
        const QJsonObject candidate = value.toObject();
        QVariantMap row;
        row.insert(QStringLiteral("label"), jsonString(candidate, "label"));
        row.insert(QStringLiteral("encoder"), jsonString(candidate, "encoder"));
        row.insert(QStringLiteral("codec"), jsonString(candidate, "codec"));
        row.insert(QStringLiteral("vendor"), jsonString(candidate, "vendor"));
        row.insert(QStringLiteral("resolution"), resolutionText(candidate));
        row.insert(QStringLiteral("fps"),
                   static_cast<int>(jsonNumber(candidate, "target_fps")));
        row.insert(QStringLiteral("achievedFps"),
                   numberText(jsonNumber(candidate, "achieved_fps"), 1));
        row.insert(QStringLiteral("speedX"),
                   numberText(jsonNumber(candidate, "speed_x"), 2));
        row.insert(QStringLiteral("bitrate"), bitrateText(candidate));
        row.insert(QStringLiteral("quality"), qualityText(candidate));
        row.insert(QStringLiteral("status"), jsonString(candidate, "status"));
        row.insert(QStringLiteral("meets"),
                   candidate.value(QStringLiteral("meets_quality")).toBool());
        row.insert(QStringLiteral("reason"), jsonString(candidate, "reason"));
        row.insert(QStringLiteral("chosen"),
                   !chosen.isEmpty()
                       && jsonString(candidate, "label") == jsonString(chosen, "label"));
        m_rows.append(row);

        const QString status = jsonString(candidate, "status");
        if (status != QStringLiteral("ok") && !jsonString(candidate, "reason").isEmpty()) {
            m_warnings << QStringLiteral("%1: %2")
                              .arg(jsonString(candidate, "label"),
                                   jsonString(candidate, "reason"));
        }
    }

    const QJsonArray skipped = object.value(QStringLiteral("skipped")).toArray();
    for (const QJsonValue &value : skipped) {
        const QJsonObject entry = value.toObject();
        m_warnings << QStringLiteral("%1 skipped: %2")
                          .arg(jsonString(entry, "encoder"), jsonString(entry, "reason"));
    }

    const QJsonArray notes = object.value(QStringLiteral("notes")).toArray();
    for (const QJsonValue &note : notes) {
        if (note.isString() && !note.toString().isEmpty())
            m_warnings << note.toString();
    }

    if (chosen.isEmpty() && !m_rows.isEmpty())
        m_warnings.prepend(QStringLiteral("No candidate met the quality and realtime target."));
}

void AutotuneBridge::setError(const QString &text)
{
    m_errorText = text.left(kMaxErrorMessage);
    emit runChanged();
}

int AutotuneBridge::elapsedMs() const
{
    return static_cast<int>(m_running ? m_clock.elapsed() : m_elapsedMs);
}

QString AutotuneBridge::injectPhaseForVerify(int kind, int done, int total,
                                             const QString &label)
{
    if (!m_verifyMode)
        return QString();
    if (kind <= 0 || kind > FERROUS_AUTOTUNE_EV_CANCELLED)
        return QString();
    applyProgressEvent(static_cast<quint32>(kind), static_cast<quint32>(qMax(0, done)),
                       static_cast<quint32>(qMax(0, total)), label);
    qInfo().noquote() << "[autotune] injected phase" << m_phase << "| progress" << m_progress
                      << "|" << m_statusText;
    return m_phase;
}

bool AutotuneBridge::verifySetEngineReady(bool ready)
{
    if (!m_verifyMode)
        return false;
    m_verifyEngineReadyValid = true;
    m_verifyEngineReady = ready;
    qInfo().noquote() << "[autotune] (verify) engine-ready override:" << ready;
    emit applyChanged();
    emit runChanged();
    return true;
}

bool AutotuneBridge::loadResultForVerify(const QString &json)
{
    if (!m_verifyMode || m_running)
        return false;
    applyResultJson(json.toUtf8());
    if (m_result.isEmpty())
        return false;
    m_phase = QStringLiteral("DONE");
    m_progress = 1.0;
    m_statusText = QStringLiteral("Recommendation ready (verify fixture)");
    m_errorText.clear();
    qWarning().noquote() << "[autotune] (verify) fixture result loaded:"
                         << "chosen" << m_chosen.value(QStringLiteral("label")).toString()
                         << "| rows" << m_rows.size() << "| warnings" << m_warnings.size()
                         << "- parser/table check, not a measurement";
    emit resultChanged();
    emit applyChanged();
    emit runChanged();
    return true;
}
