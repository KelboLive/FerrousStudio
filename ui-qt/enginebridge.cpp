#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QStandardPaths>
#include <QStringList>
#include <QTime>

#include <utility>

namespace {

constexpr auto kDllName = "ferrous_ffi.dll";
constexpr int kPollIntervalMs = 20;   // 50 Hz on the GUI thread
constexpr int kMaxEventsPerTick = 64; // keep one timer tick bounded
constexpr int kEventLogLimit = 100;

QString native(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString codeText(qint32 code)
{
    switch (code) {
    case FERROUS_OK: return QStringLiteral("OK");
    case FERROUS_E_INVALID: return QStringLiteral("invalid (-1)");
    case FERROUS_E_NOT_RUNNING: return QStringLiteral("not running (-2)");
    case FERROUS_E_BUSY: return QStringLiteral("busy (-3)");
    case FERROUS_E_ENGINE: return QStringLiteral("engine (-4)");
    case FERROUS_E_PANIC: return QStringLiteral("panic (-5)");
    case FERROUS_E_UNSUPPORTED: return QStringLiteral("unsupported (-6)");
    case FERROUS_E_TIMEOUT: return QStringLiteral("timeout (-7)");
    case FERROUS_E_AGAIN: return QStringLiteral("again (-8)");
    default: return QStringLiteral("code %1").arg(code);
    }
}

QString eventKindName(int kind)
{
    switch (kind) {
    case FERROUS_EV_INFO: return QStringLiteral("info");
    case FERROUS_EV_ERROR: return QStringLiteral("error");
    case FERROUS_EV_OUTPUT_STARTED: return QStringLiteral("output_started");
    case FERROUS_EV_OUTPUT_STOPPED: return QStringLiteral("output_stopped");
    case FERROUS_EV_SOURCE_ERROR: return QStringLiteral("source_error");
    case FERROUS_EV_PREVIEW_READY: return QStringLiteral("preview_ready");
    case FERROUS_EV_DEVICE_LOST: return QStringLiteral("device_lost");
    case FERROUS_EV_ENGINE_STARTED: return QStringLiteral("engine_started");
    case FERROUS_EV_ENGINE_START_FAILED: return QStringLiteral("engine_start_failed");
    case FERROUS_EV_SETTINGS_APPLIED: return QStringLiteral("settings_applied");
    case FERROUS_EV_SETTINGS_FAILED: return QStringLiteral("settings_failed");
    case FERROUS_EV_EVENTS_DROPPED: return QStringLiteral("events_dropped");
    default: return QStringLiteral("event_%1").arg(kind);
    }
}

bool isErrorEvent(int kind)
{
    return kind == FERROUS_EV_ERROR
        || kind == FERROUS_EV_SOURCE_ERROR
        || kind == FERROUS_EV_DEVICE_LOST
        || kind == FERROUS_EV_ENGINE_START_FAILED
        || kind == FERROUS_EV_SETTINGS_FAILED;
}

QString abiText(quint32 version)
{
    const quint32 major = (version >> 16) & 0xffffu;
    const quint32 minor = version & 0xffffu;
    return minor == 0 ? QString::number(major)
                      : QStringLiteral("%1.%2").arg(major).arg(minor);
}

} // namespace

EngineBridge::EngineBridge(QObject *parent)
    : QObject(parent)
{
    m_appClock.start();

    m_statsTimer.setInterval(1000);
    connect(&m_statsTimer, &QTimer::timeout, this, &EngineBridge::refreshStatus);

    // The event timer is intentionally cheap: poll at most a bounded batch of
    // events per tick so a queue burst cannot monopolise the GUI thread.
    m_pollTimer.setInterval(kPollIntervalMs);
    connect(&m_pollTimer, &QTimer::timeout, this, &EngineBridge::pollEvents);

    m_settingsRetry.setSingleShot(true);
    m_settingsRetry.setInterval(150);
    connect(&m_settingsRetry, &QTimer::timeout, this, &EngineBridge::beginSettingsApply);

    m_collectionRetry.setSingleShot(true);
    m_collectionRetry.setInterval(150);
    connect(&m_collectionRetry, &QTimer::timeout, this, &EngineBridge::applyDefaultCollection);

    probe();
}

EngineBridge::~EngineBridge()
{
    // Destroy the engine before the library is released: the DLL must never be
    // unloaded while render/audio/Link threads may still be alive.
    reset();
}

void EngineBridge::noteWindowShown()
{
    m_windowShownClock.start();
    m_windowShown = true;
    m_windowShownAtMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
    qInfo().noquote() << "[startup] window shown at" << m_windowShownAtMs
                      << "ms from app start";
}

void EngineBridge::noteFirstFrame(qint64 elapsedMs)
{
    m_firstFrameMs = elapsedMs;
    const qint64 sinceShow = m_windowShown ? m_windowShownClock.elapsed() : -1;
    const qint64 appMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
    qInfo().noquote() << "[startup] first frame after" << elapsedMs
                      << "ms from window show |" << appMs << "ms from app start"
                      << "(bridge clock:" << sinceShow << "ms)";
}

void EngineBridge::reset()
{
    m_statsTimer.stop();
    m_pollTimer.stop();
    m_settingsRetry.stop();
    m_collectionRetry.stop();

    if (m_engine != nullptr && m_destroy != nullptr) {
        QElapsedTimer joinClock;
        joinClock.start();
        qInfo().noquote() << "[engine] destroying handle" << m_engine
                          << "(destroy joins any in-flight async start/apply)";
        m_destroy(m_engine);
        qInfo().noquote() << "[engine] destroy/join returned in"
                          << joinClock.elapsed() << "ms";
    }
    m_engine = nullptr;

    m_versionString = nullptr;
    m_abiVersion = nullptr;
    m_create = nullptr;
    m_startAsync = nullptr;
    m_destroy = nullptr;
    m_applySettings = nullptr;
    m_applySettingsAsync = nullptr;
    m_settingsJson = nullptr;
    m_setCollection = nullptr;
    m_collectionJson = nullptr;
    m_sceneCountFn = nullptr;
    m_statusJsonFn = nullptr;
    m_lastErrorFn = nullptr;
    m_rendererFn = nullptr;
    m_pollEvent = nullptr;
    m_stringFree = nullptr;
    m_threadLastError = nullptr;

    // PreventUnloadHint keeps the DLL mapped until process exit, so deleting
    // QLibrary never detaches a live engine or its callbacks.
    delete m_library;
    m_library = nullptr;

    m_status.clear();
    m_detail.clear();
    m_libraryPath.clear();
    m_abiVersionText.clear();
    m_engineVersion.clear();
    m_engineShortVersion.clear();
    m_renderer.clear();
    m_lastError.clear();
    m_statusJson.clear();
    m_settingsPath.clear();
    m_settingsApplyResult.clear();
    m_collectionApplyResult.clear();
    m_pendingSettingsDocument.clear();
    m_state.clear();
    m_sceneCount = 0;
    m_engineFps = 0.0;
    m_ready = false;
    m_asyncStart = false;
    m_settingsPending = false;
    m_settingsRetryCount = 0;
    m_collectionRetryCount = 0;
    m_eventLog.clear();
    m_lastEvent.clear();
    m_lastEventKind.clear();
    m_lastEventError = false;
    m_eventCount = 0;
    m_droppedEvents = 0;
    m_asyncStartMs = -1;
    m_asyncStartAtMs = -1;
}

void EngineBridge::fail(const QString &status, const QString &detail)
{
    m_ready = false;
    m_status = status;
    m_detail = detail;
    qWarning().noquote() << "[engine]" << status << "\n" << detail;
    emit statusChanged();
    emit eventsChanged();
}

QString EngineBridge::threadError() const
{
    if (m_threadLastError == nullptr)
        return {};
    char buffer[1024] = {};
    m_threadLastError(buffer, sizeof(buffer));
    return QString::fromUtf8(buffer);
}

QString EngineBridge::engineError() const
{
    if (m_engine == nullptr || m_lastErrorFn == nullptr || m_stringFree == nullptr)
        return {};
    char *raw = nullptr;
    const qint32 result = m_lastErrorFn(m_engine, &raw);
    QString message;
    if (raw != nullptr) {
        message = QString::fromUtf8(raw);
        m_stringFree(raw);
    }
    if (result < 0)
        return {};
    return message;
}

void EngineBridge::probe()
{
    reset();
    emit statusChanged();

    QStringList candidates;
    QStringList attempts;

    const auto addCandidate = [&](const QString &raw, const QString &source) {
        if (raw.trimmed().isEmpty())
            return;

        QString path = raw.trimmed();
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QString::fromLatin1(kDllName));
        path = QDir::cleanPath(QFileInfo(path).absoluteFilePath());

        const QString note = source + QStringLiteral(": ") + native(path);
        if (!candidates.contains(path)) {
            candidates.append(path);
            attempts.append(note);
        } else {
            attempts.append(note + QStringLiteral(" (duplicate)"));
        }
    };

    // 1. Environment override. The task names FERRROUS_FFI_DLL; accept the
    //    correctly spelled FERROUS_FFI_DLL too, so both spellings work.
    addCandidate(qEnvironmentVariable("FERROUS_FFI_DLL"),
                 QStringLiteral("FERROUS_FFI_DLL"));
    addCandidate(qEnvironmentVariable("FERRROUS_FFI_DLL"),
                 QStringLiteral("FERRROUS_FFI_DLL"));

    // 2. Next to the executable (windeployqt / staging layout).
    const QString appDir = QCoreApplication::applicationDirPath();
    addCandidate(QDir(appDir).filePath(QString::fromLatin1(kDllName)),
                 QStringLiteral("exe dir"));

    // 3. Cargo release output, relative to ui-qt/build/ferrous_qt.exe.
    addCandidate(QDir(appDir).filePath(QStringLiteral("../../target/release/") +
                                       QString::fromLatin1(kDllName)),
                 QStringLiteral("target/release"));

    for (const QString &candidate : std::as_const(candidates)) {
        if (!QFileInfo::exists(candidate)) {
            attempts.append(QStringLiteral("missing: ") + native(candidate));
            continue;
        }

        auto *library = new QLibrary(candidate, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            attempts.append(QStringLiteral("load failed: ") + native(candidate) + QStringLiteral(" (") +
                            library->errorString() + QLatin1Char(')'));
            delete library;
            continue;
        }

        m_library = library;
        m_libraryPath = native(candidate);
        break;
    }

    if (m_library == nullptr) {
        QString detail = QStringLiteral("ferrous_ffi.dll was not found. Looked in:\n");
        detail += attempts.join(QLatin1Char('\n'));
        detail += QStringLiteral("\n\nBuild it with: cargo build --release -p ferrous-ffi\n"
                                 "The shell runs standalone until then.");
        m_state = QStringLiteral("absent");
        fail(QStringLiteral("engine: not built"), detail);
        return;
    }

    // Resolve every symbol explicitly. Required lifecycle/getter symbols are
    // hard ABI requirements; the async entry points and event poll are optional
    // so this shell still runs against a pre-async DLL.
    m_versionString = reinterpret_cast<VersionStringFn>(
        m_library->resolve("ferrous_version_string"));
    m_abiVersion = reinterpret_cast<AbiVersionFn>(
        m_library->resolve("ferrous_abi_version"));
    m_create = reinterpret_cast<CreateFn>(m_library->resolve("ferrous_engine_create"));
    m_startAsync = reinterpret_cast<StartAsyncFn>(
        m_library->resolve("ferrous_engine_start_async"));
    m_destroy = reinterpret_cast<DestroyFn>(m_library->resolve("ferrous_engine_destroy"));
    m_applySettings = reinterpret_cast<ApplySettingsFn>(
        m_library->resolve("ferrous_engine_apply_settings"));
    m_applySettingsAsync = reinterpret_cast<ApplySettingsAsyncFn>(
        m_library->resolve("ferrous_engine_apply_settings_async"));
    m_settingsJson = reinterpret_cast<SettingsJsonFn>(
        m_library->resolve("ferrous_engine_settings_json"));
    m_setCollection = reinterpret_cast<SetCollectionFn>(
        m_library->resolve("ferrous_engine_set_collection"));
    m_collectionJson = reinterpret_cast<CollectionJsonFn>(
        m_library->resolve("ferrous_engine_collection_json"));
    m_sceneCountFn = reinterpret_cast<SceneCountFn>(
        m_library->resolve("ferrous_engine_scene_count"));
    m_statusJsonFn = reinterpret_cast<StatusJsonFn>(
        m_library->resolve("ferrous_engine_status_json"));
    m_lastErrorFn = reinterpret_cast<LastErrorFn>(
        m_library->resolve("ferrous_engine_last_error"));
    m_rendererFn = reinterpret_cast<RendererFn>(m_library->resolve("ferrous_engine_renderer"));
    m_pollEvent = reinterpret_cast<PollEventFn>(
        m_library->resolve("ferrous_engine_poll_event"));
    m_stringFree = reinterpret_cast<StringFreeFn>(
        m_library->resolve("ferrous_string_free"));
    m_threadLastError = reinterpret_cast<ThreadLastErrorFn>(
        m_library->resolve("ferrous_last_error"));

    struct Symbol {
        const char *name;
        bool resolved;
        bool required;
    };
    const Symbol symbols[] = {
        {"ferrous_abi_version", m_abiVersion != nullptr, true},
        {"ferrous_version_string", m_versionString != nullptr, true},
        {"ferrous_engine_create", m_create != nullptr, true},
        {"ferrous_engine_start_async", m_startAsync != nullptr, false},
        {"ferrous_engine_destroy", m_destroy != nullptr, true},
        {"ferrous_engine_apply_settings", m_applySettings != nullptr, true},
        {"ferrous_engine_apply_settings_async", m_applySettingsAsync != nullptr, false},
        {"ferrous_engine_settings_json", m_settingsJson != nullptr, true},
        {"ferrous_engine_set_collection", m_setCollection != nullptr, true},
        {"ferrous_engine_collection_json", m_collectionJson != nullptr, true},
        {"ferrous_engine_scene_count", m_sceneCountFn != nullptr, true},
        {"ferrous_engine_status_json", m_statusJsonFn != nullptr, true},
        {"ferrous_engine_last_error", m_lastErrorFn != nullptr, true},
        {"ferrous_engine_renderer", m_rendererFn != nullptr, true},
        {"ferrous_engine_poll_event", m_pollEvent != nullptr, false},
        {"ferrous_string_free", m_stringFree != nullptr, true},
        {"ferrous_last_error", m_threadLastError != nullptr, true},
    };

    QStringList symbolNotes;
    QStringList missing;
    for (const Symbol &symbol : symbols) {
        symbolNotes.append(QString::fromLatin1(symbol.name) + QStringLiteral(": ") +
                           (symbol.resolved ? QStringLiteral("resolved")
                                            : QStringLiteral("missing")));
        if (symbol.required && !symbol.resolved)
            missing.append(QString::fromLatin1(symbol.name));
    }

    if (m_abiVersion == nullptr) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nbut the FFI ABI entry point is missing.\n") +
                         symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI incomplete"), detail);
        return;
    }

    const quint32 version = m_abiVersion();
    if (version == 0) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nferrous_abi_version() returned 0.\n") +
                         symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI invalid"), detail);
        return;
    }

    m_abiVersionText = abiText(version);
    if (version != FERROUS_ABI_VERSION) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nABI 0x%1 (%2) does not match this shell's 0x%3 (%4).")
                             .arg(version, 8, 16, QLatin1Char('0'))
                             .arg(m_abiVersionText)
                             .arg(FERROUS_ABI_VERSION, 8, 16, QLatin1Char('0'))
                             .arg(abiText(FERROUS_ABI_VERSION));
        detail += QLatin1Char('\n') + symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI mismatch"), detail);
        return;
    }

    if (!missing.isEmpty()) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nABI %1 matches, but required symbols are missing:\n")
                             .arg(m_abiVersionText);
        detail += missing.join(QStringLiteral(", "));
        detail += QLatin1Char('\n') + symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI incomplete"), detail);
        return;
    }

    m_engineVersion = m_versionString != nullptr
                          ? QString::fromUtf8(m_versionString()).trimmed()
                          : QStringLiteral("Ferrous engine (ABI %1)").arg(m_abiVersionText);

    qInfo().noquote() << "[engine] loaded" << m_libraryPath;
    qInfo().noquote() << "[engine] version:" << m_engineVersion
                      << "| ABI:" << m_abiVersionText;
    qInfo().noquote() << "[engine] async entry points:"
                      << (m_startAsync != nullptr ? "start_async" : "start(MISSING, sync fallback)")
                      << "|"
                      << (m_applySettingsAsync != nullptr ? "apply_settings_async"
                                                          : "apply_settings(MISSING, sync fallback)")
                      << "|"
                      << (m_pollEvent != nullptr ? "poll_event" : "poll_event(MISSING)");

    m_state = QStringLiteral("loaded");
    m_statsTimer.start();
    startEngine();
}

void EngineBridge::startEngine()
{
    // Prefer the non-blocking lifecycle when the DLL exports both the async
    // starter and the event poll that reports its completion.
    if (m_startAsync != nullptr && m_pollEvent != nullptr) {
        m_asyncStart = true;
        m_state = QStringLiteral("starting");
        m_ready = false;

        m_asyncStartAtMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
        QElapsedTimer startClock;
        startClock.start();
        FerrousEngine *handle = m_startAsync();
        m_asyncStartMs = startClock.elapsed();

        if (handle == nullptr) {
            m_state = QStringLiteral("failed");
            m_lastError = threadError();
            QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                             QStringLiteral("\nferrous_engine_start_async() returned null.");
            if (!m_lastError.isEmpty())
                detail += QStringLiteral("\nferrous_last_error: ") + m_lastError;
            fail(QStringLiteral("engine: create failed"), detail);
            return;
        }

        m_engine = handle;
        m_pollTimer.start();
        qInfo().noquote() << "[engine] start_async returned in" << m_asyncStartMs
                          << "ms; waiting for FERROUS_EV_ENGINE_STARTED (handle" << m_engine
                          << ")";
        updateStatus();
        emit statusChanged();
        return;
    }

    // Fallback for older DLLs. This blocks ~1 s on the GUI thread, exactly as
    // the first connected slice did; it is only reached when start_async or
    // poll_event is missing.
    m_asyncStart = false;
    m_state = QStringLiteral("starting");
    m_ready = false;
    qWarning() << "[engine] async lifecycle unavailable; falling back to blocking create";

    if (m_create == nullptr || m_destroy == nullptr) {
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI incomplete"),
             QStringLiteral("create/destroy are not available."));
        return;
    }

    QElapsedTimer startClock;
    startClock.start();
    m_engine = m_create();
    qInfo() << "[engine] ferrous_engine_create() returned in" << startClock.elapsed() << "ms";
    if (m_engine == nullptr) {
        m_state = QStringLiteral("failed");
        m_lastError = threadError();
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nferrous_engine_create() returned null.");
        if (!m_lastError.isEmpty())
            detail += QStringLiteral("\nferrous_last_error: ") + m_lastError;
        fail(QStringLiteral("engine: create failed"), detail);
        return;
    }
    qInfo().noquote() << "[engine] handle created" << m_engine;

    // A synchronous create is already ready; the sync settings path follows.
    m_ready = true;
    m_state = QStringLiteral("running");
    if (m_pollEvent != nullptr)
        m_pollTimer.start();

    const QString settingsDocument = prepareSettingsDocument();
    if (m_applySettings != nullptr) {
        const QByteArray utf8 = settingsDocument.toUtf8();
        const qint32 code = m_applySettings(m_engine, utf8.constData());
        m_settingsApplyResult = codeText(code) + QStringLiteral(" (sync fallback)");
        if (code == FERROUS_OK) {
            qInfo() << "[engine] apply_settings -> OK";
        } else {
            m_lastError = engineError();
            qWarning().noquote() << "[engine] apply_settings failed:" << codeText(code)
                                 << m_lastError;
        }
    } else {
        m_settingsApplyResult = QStringLiteral("not resolved");
    }

    applyDefaultCollection();

    if (m_sceneCountFn != nullptr)
        m_sceneCount = static_cast<int>(m_sceneCountFn(m_engine));

    m_lastError = engineError();
    refreshStatus();
}

QString EngineBridge::prepareSettingsDocument(bool *needsRetry)
{
    if (needsRetry != nullptr)
        *needsRetry = false;

    QString settingsDocument;
    if (m_settingsJson != nullptr && m_engine != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_settingsJson(m_engine, &raw);
        if (code == FERROUS_OK && raw != nullptr) {
            settingsDocument = QString::fromUtf8(raw);
        } else if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            // The engine is temporarily unavailable (async start/apply). Do not
            // substitute defaults: retry once the completion event clears it.
            if (needsRetry != nullptr)
                *needsRetry = true;
            if (raw != nullptr && m_stringFree != nullptr)
                m_stringFree(raw);
            qInfo().noquote() << "[engine] settings_json ->" << codeText(code)
                              << "; will retry";
            return {};
        } else {
            qWarning().noquote() << "[engine] settings_json failed:" << codeText(code)
                                 << threadError();
        }
        if (raw != nullptr && m_stringFree != nullptr)
            m_stringFree(raw);
    }
    if (settingsDocument.isEmpty()) {
        // Settings has #[serde(default)], so an empty object is the defaults.
        settingsDocument = QStringLiteral("{}");
        qWarning() << "[engine] using the built-in default settings document";
    }

    const QString tempDir = QStandardPaths::writableLocation(QStandardPaths::TempLocation);
    m_settingsPath = QDir(tempDir).filePath(QStringLiteral("ferrous-qt-shell-settings.json"));
    QFile settingsFile(m_settingsPath);
    if (settingsFile.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        settingsFile.write(settingsDocument.toUtf8());
        settingsFile.close();
        qInfo().noquote() << "[engine] settings document:" << native(m_settingsPath)
                          << settingsDocument.size() << "bytes";
    } else {
        qWarning().noquote() << "[engine] could not write" << native(m_settingsPath)
                             << settingsFile.errorString();
    }

    return settingsDocument;
}

void EngineBridge::beginSettingsApply()
{
    if (m_engine == nullptr || !m_ready)
        return;

    if (m_pendingSettingsDocument.isEmpty()) {
        bool retry = false;
        const QString prepared = prepareSettingsDocument(&retry);
        if (retry) {
            m_settingsApplyResult = QStringLiteral("settings_json busy (retrying)");
            ++m_settingsRetryCount;
            if (m_settingsRetryCount <= 40) {
                qInfo() << "[engine] settings read busy; retry" << m_settingsRetryCount
                        << "in" << m_settingsRetry.interval() << "ms";
                m_settingsRetry.start();
            } else {
                qWarning() << "[engine] settings read stayed busy; giving up";
            }
            updateStatus();
            emit statusChanged();
            return;
        }
        m_pendingSettingsDocument = prepared;
    }
    const QString document = m_pendingSettingsDocument;

    if (m_applySettingsAsync != nullptr) {
        const QByteArray utf8 = document.toUtf8();
        const qint32 code = m_applySettingsAsync(m_engine, utf8.constData());
        if (code == FERROUS_OK) {
            m_settingsApplyResult = QStringLiteral("queued (async)");
            m_settingsPending = true;
            m_settingsRetryCount = 0;
            m_state = QStringLiteral("applying");
            qInfo().noquote() << "[engine] apply_settings_async queued ("
                              << document.size() << "bytes); waiting for"
                              << "FERROUS_EV_SETTINGS_APPLIED";
            updateStatus();
            emit statusChanged();
            return;
        }

        if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            m_settingsApplyResult = codeText(code) + QStringLiteral(" (retrying)");
            ++m_settingsRetryCount;
            if (m_settingsRetryCount <= 40) {
                qInfo().noquote() << "[engine] apply_settings_async ->" << codeText(code)
                                  << "; retry" << m_settingsRetryCount << "in"
                                  << m_settingsRetry.interval() << "ms";
                m_settingsRetry.start();
            } else {
                qWarning() << "[engine] apply_settings_async stayed busy; giving up";
                m_pendingSettingsDocument.clear();
                m_lastError = threadError();
                applyDefaultCollection();
            }
            updateStatus();
            emit statusChanged();
            return;
        }

        m_settingsApplyResult = codeText(code);
        m_pendingSettingsDocument.clear();
        m_lastError = engineError();
        qWarning().noquote() << "[engine] apply_settings_async failed:" << codeText(code)
                             << m_lastError;
        applyDefaultCollection();
        updateStatus();
        emit statusChanged();
        return;
    }

    // apply_settings_async exists only on the new DLL; this branch covers the
    // narrow case of start_async + poll_event but no async apply.
    if (m_applySettings != nullptr) {
        qWarning() << "[engine] apply_settings_async missing; applying synchronously";
        const QByteArray utf8 = document.toUtf8();
        const qint32 code = m_applySettings(m_engine, utf8.constData());
        m_settingsApplyResult = codeText(code) + QStringLiteral(" (sync fallback)");
        m_pendingSettingsDocument.clear();
        if (code == FERROUS_OK) {
            qInfo() << "[engine] apply_settings -> OK";
        } else {
            m_lastError = engineError();
            qWarning().noquote() << "[engine] apply_settings failed:" << codeText(code)
                                 << m_lastError;
        }
        applyDefaultCollection();
        updateStatus();
        emit statusChanged();
    }
}

void EngineBridge::applySettingsAsync(const QString &json)
{
    if (m_engine == nullptr) {
        m_lastError = QStringLiteral("no engine handle");
        emit statusChanged();
        return;
    }
    if (json.trimmed().isEmpty()) {
        m_lastError = QStringLiteral("empty settings document");
        emit statusChanged();
        return;
    }

    m_pendingSettingsDocument = json;
    m_settingsRetryCount = 0;
    beginSettingsApply();
}

void EngineBridge::applyDefaultCollection()
{
    m_collectionRetry.stop();
    if (m_engine == nullptr || !m_ready)
        return;

    if (m_collectionJson == nullptr || m_setCollection == nullptr) {
        m_collectionApplyResult = QStringLiteral("not resolved");
        return;
    }

    // Re-apply the engine's own collection. This is an idempotent smoke test
    // (the shell never overwrites user data here). It is cheap, but the engine
    // can report busy/again while async work owns the slot; retry instead of
    // treating that transient code as a failure.
    char *raw = nullptr;
    const qint32 readCode = m_collectionJson(m_engine, &raw);
    if (readCode != FERROUS_OK || raw == nullptr) {
        m_collectionApplyResult = QStringLiteral("collection_json %1").arg(codeText(readCode));
        if (raw != nullptr && m_stringFree != nullptr)
            m_stringFree(raw);
        if (readCode == FERROUS_E_BUSY || readCode == FERROUS_E_AGAIN) {
            ++m_collectionRetryCount;
            if (m_collectionRetryCount <= 40) {
                qInfo().noquote() << "[engine] collection_json ->" << codeText(readCode)
                                  << "; retry" << m_collectionRetryCount;
                m_collectionRetry.start();
            }
        } else {
            qWarning().noquote() << "[engine] collection_json failed:"
                                 << codeText(readCode) << threadError();
        }
        return;
    }

    const qint32 code = m_setCollection(m_engine, raw);
    m_stringFree(raw);

    m_collectionApplyResult = codeText(code);
    if (code == FERROUS_OK) {
        m_collectionRetryCount = 0;
        qInfo() << "[engine] set_collection (defaults) -> OK";
    } else if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
        ++m_collectionRetryCount;
        if (m_collectionRetryCount <= 40) {
            qInfo().noquote() << "[engine] set_collection ->" << codeText(code)
                              << "; retry" << m_collectionRetryCount;
            m_collectionRetry.start();
        } else {
            qWarning() << "[engine] set_collection stayed busy; giving up";
        }
    } else {
        m_lastError = engineError();
        qWarning().noquote() << "[engine] set_collection failed:" << codeText(code)
                             << m_lastError;
    }

    updateStatus();
    emit statusChanged();
}

void EngineBridge::pollEvents()
{
    if (m_engine == nullptr || m_pollEvent == nullptr)
        return;

    for (int i = 0; i < kMaxEventsPerTick; ++i) {
        FerrousEvent event{};
        event.struct_size = static_cast<quint32>(sizeof(FerrousEvent));
        event.payload_json = nullptr;

        const int result = m_pollEvent(m_engine, &event);
        if (result == 0)
            break;
        if (result < 0) {
            qWarning().noquote() << "[engine] poll_event failed:" << result
                                 << threadError();
            break;
        }

        QString payload;
        if (event.payload_json != nullptr) {
            payload = QString::fromUtf8(event.payload_json);
            if (m_stringFree != nullptr)
                m_stringFree(event.payload_json);
            event.payload_json = nullptr;
        }
        handleEvent(event, payload);
    }
}

void EngineBridge::handleEvent(const FerrousEvent &event, const QString &payload)
{
    QJsonObject object;
    const QJsonDocument document = QJsonDocument::fromJson(payload.toUtf8());
    if (document.isObject())
        object = document.object();

    QString kind = object.value(QStringLiteral("kind")).toString();
    if (kind.isEmpty())
        kind = eventKindName(event.kind);

    QString message = object.value(QStringLiteral("message")).toString();
    const bool error = isErrorEvent(event.kind);

    switch (event.kind) {
    case FERROUS_EV_ENGINE_STARTED: {
        // The only place the async lifecycle marks the engine ready.
        m_ready = true;
        m_state = QStringLiteral("running");
        m_settingsPending = false;
        const qint64 sinceShown = m_windowShown ? m_windowShownClock.elapsed() : -1;
        const qint64 appMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
        const qint64 startLatency = (m_asyncStartAtMs >= 0 && appMs >= m_asyncStartAtMs)
                                        ? appMs - m_asyncStartAtMs
                                        : -1;
        qInfo().noquote() << "[startup] ENGINE_STARTED observed at" << appMs
                          << "ms from app start (start_async requested at"
                          << m_asyncStartAtMs << "ms; completion within" << startLatency
                          << "ms) |"
                          << (sinceShown >= 0
                                  ? QStringLiteral("%1 ms after window show").arg(sinceShown)
                                  : QStringLiteral("before window show"))
                          << "(window shown at" << m_windowShownAtMs
                          << "ms) | first frame at" << m_firstFrameMs
                          << "ms after show | start_async call returned in"
                          << m_asyncStartMs << "ms";
        if (message.isEmpty())
            message = QStringLiteral("engine started");
        updateStatus();
        emit statusChanged();
        beginSettingsApply();
        break;
    }
    case FERROUS_EV_ENGINE_START_FAILED: {
        m_ready = false;
        m_state = QStringLiteral("failed");
        m_settingsPending = false;
        m_lastError = message.isEmpty() ? threadError() : message;
        if (message.isEmpty())
            message = QStringLiteral("engine start failed");
        qCritical().noquote() << "[engine] async start failed:" << message;
        updateStatus();
        emit statusChanged();
        break;
    }
    case FERROUS_EV_SETTINGS_APPLIED: {
        m_ready = true;
        m_state = QStringLiteral("running");
        m_settingsPending = false;
        m_settingsApplyResult = QStringLiteral("applied (async)");
        m_pendingSettingsDocument.clear();
        if (message.isEmpty())
            message = QStringLiteral("settings applied");
        qInfo() << "[engine] apply_settings_async completed (SETTINGS_APPLIED)";
        updateStatus();
        emit statusChanged();
        applyDefaultCollection();
        break;
    }
    case FERROUS_EV_SETTINGS_FAILED: {
        m_state = m_ready ? QStringLiteral("running") : QStringLiteral("starting");
        m_settingsPending = false;
        m_settingsApplyResult = codeText(event.code);
        m_pendingSettingsDocument.clear();
        if (!message.isEmpty())
            m_lastError = message;
        else
            m_lastError = engineError();
        if (message.isEmpty())
            message = QStringLiteral("settings failed: %1").arg(codeText(event.code));
        qWarning().noquote() << "[engine] apply_settings_async failed:"
                             << codeText(event.code) << message;
        updateStatus();
        emit statusChanged();
        applyDefaultCollection();
        break;
    }
    case FERROUS_EV_EVENTS_DROPPED: {
        const int dropped = object.value(QStringLiteral("dropped")).toInt();
        m_droppedEvents += dropped;
        message = QStringLiteral("%1 event%2 dropped (queue overflow)")
                      .arg(dropped)
                      .arg(dropped == 1 ? QString() : QStringLiteral("s"));
        qWarning().noquote() << "[engine] FFI event queue overflow:" << dropped
                             << "dropped; total" << m_droppedEvents;
        updateStatus();
        emit statusChanged();
        break;
    }
    case FERROUS_EV_DEVICE_LOST:
        m_lastError = message.isEmpty() ? QStringLiteral("GPU device lost") : message;
        if (message.isEmpty())
            message = QStringLiteral("GPU device lost");
        updateStatus();
        emit statusChanged();
        break;
    default:
        break;
    }

    if (message.isEmpty())
        message = kind;
    appendEventLog(kind, message, error);
}

void EngineBridge::appendEventLog(const QString &kind, const QString &message, bool error)
{
    const QString line = QTime::currentTime().toString(QStringLiteral("HH:mm:ss.zzz")) +
                         QStringLiteral(" · ") + kind +
                         (message.isEmpty() ? QString()
                                            : QStringLiteral(" · ") + message);

    m_eventLog.append(line);
    while (m_eventLog.size() > kEventLogLimit)
        m_eventLog.removeFirst();

    ++m_eventCount;
    m_lastEventKind = kind;
    m_lastEvent = message;
    m_lastEventError = error;

    if (error)
        qWarning().noquote() << "[event]" << line;
    else
        qInfo().noquote() << "[event]" << line;

    emit eventsChanged();
    emit eventLogged(kind, message, error);
}

void EngineBridge::refreshStatus()
{
    if (m_engine == nullptr)
        return;

    if (m_statusJsonFn != nullptr && m_stringFree != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_statusJsonFn(m_engine, &raw);
        if (code == FERROUS_OK && raw != nullptr) {
            m_statusJson = QString::fromUtf8(raw);

            QJsonParseError parseError{};
            const QJsonDocument document = QJsonDocument::fromJson(m_statusJson.toUtf8(),
                                                                   &parseError);
            if (parseError.error == QJsonParseError::NoError && document.isObject()) {
                const QJsonObject object = document.object();
                const QString renderer = object.value(QStringLiteral("renderer")).toString();
                if (!renderer.isEmpty())
                    m_renderer = renderer;
                if (object.contains(QStringLiteral("scene_count")))
                    m_sceneCount = object.value(QStringLiteral("scene_count")).toInt(m_sceneCount);
                m_engineFps = object.value(QStringLiteral("fps")).toDouble(m_engineFps);
                const QString version = object.value(QStringLiteral("version")).toString();
                if (!version.isEmpty()) {
                    m_engineShortVersion = version;
                    if (m_engineVersion.isEmpty())
                        m_engineVersion = version;
                }

                const QString reportedState = object.value(QStringLiteral("state")).toString();
                if (m_state != QLatin1String("failed")) {
                    if (m_asyncStart && !m_ready) {
                        // Never report ready before ENGINE_STARTED.
                        m_state = QStringLiteral("starting");
                    } else if (m_settingsPending) {
                        m_state = QStringLiteral("applying");
                    } else if (!reportedState.isEmpty()) {
                        m_state = reportedState;
                    }
                }
            } else {
                qWarning().noquote() << "[engine] status_json parse error:"
                                     << parseError.errorString();
            }
        } else if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            // Informational: the async worker owns the slot right now.
            qInfo().noquote() << "[engine] status_json ->" << codeText(code) << "(non-blocking)";
        } else {
            qWarning().noquote() << "[engine] status_json failed:" << codeText(code)
                                 << threadError();
        }
        if (raw != nullptr)
            m_stringFree(raw);
    }

    if (m_rendererFn != nullptr && m_stringFree != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_rendererFn(m_engine, &raw);
        if (code == FERROUS_OK && raw != nullptr) {
            const QString renderer = QString::fromUtf8(raw);
            if (!renderer.isEmpty())
                m_renderer = renderer;
        }
        if (raw != nullptr)
            m_stringFree(raw);
    }

    const QString error = engineError();
    if (error != m_lastError)
        m_lastError = error;

    updateStatus();
    emit statusChanged();
}

void EngineBridge::updateStatus()
{
    if (m_engine == nullptr)
        return;

    if (m_state == QLatin1String("starting")) {
        m_status = QStringLiteral("engine: starting…");
    } else if (m_state == QLatin1String("applying")) {
        m_status = QStringLiteral("engine: applying…");
    } else if (m_state == QLatin1String("busy")) {
        m_status = QStringLiteral("engine: busy");
    } else if (m_state == QLatin1String("failed")) {
        m_status = QStringLiteral("engine: start failed");
    } else {
        QString shortRenderer = m_renderer.trimmed();
        if (shortRenderer.startsWith(QStringLiteral("GPU"))) {
            shortRenderer = QStringLiteral("GPU");
        } else if (shortRenderer.startsWith(QStringLiteral("CPU"))) {
            shortRenderer = QStringLiteral("CPU");
        } else if (shortRenderer.isEmpty()) {
            shortRenderer = QStringLiteral("running");
        }

        m_status = QStringLiteral("engine: %1").arg(shortRenderer);
        if (!m_engineShortVersion.isEmpty())
            m_status += QStringLiteral(" · v%1").arg(m_engineShortVersion);
        m_status += QStringLiteral(" · %1 scene%2")
                        .arg(m_sceneCount)
                        .arg(m_sceneCount == 1 ? QString() : QStringLiteral("s"));
    }

    QStringList lines;
    lines.append(QStringLiteral("DLL: ") + m_libraryPath);
    lines.append(QStringLiteral("Version: ") + m_engineVersion);
    lines.append(QStringLiteral("ABI: ") + m_abiVersionText);
    lines.append(QStringLiteral("State: ") + m_state +
                 (m_ready ? QStringLiteral(" · ready") : QStringLiteral(" · not ready")));
    lines.append(QStringLiteral("Lifecycle: ") +
                 (m_asyncStart ? QStringLiteral("async (start_async + poll_event)")
                               : QStringLiteral("sync fallback")));
    lines.append(QStringLiteral("Renderer: ") +
                 (m_renderer.isEmpty() ? QStringLiteral("unknown") : m_renderer));
    lines.append(QStringLiteral("Scenes: %1").arg(m_sceneCount));
    lines.append(QStringLiteral("FPS: %1").arg(m_engineFps, 0, 'f', 1));
    lines.append(QStringLiteral("Settings apply: ") + m_settingsApplyResult +
                 QStringLiteral(" (") + native(m_settingsPath) + QLatin1Char(')'));
    lines.append(QStringLiteral("Collection apply: ") + m_collectionApplyResult);
    lines.append(QStringLiteral("Events: %1 · dropped: %2")
                     .arg(m_eventCount)
                     .arg(m_droppedEvents));
    if (!m_lastEvent.isEmpty())
        lines.append(QStringLiteral("Last event: ") + m_lastEventKind +
                     QStringLiteral(" · ") + m_lastEvent);
    lines.append(QStringLiteral("Last error: ") +
                 (m_lastError.isEmpty() ? QStringLiteral("none") : m_lastError));
    m_detail = lines.join(QLatin1Char('\n'));
}
