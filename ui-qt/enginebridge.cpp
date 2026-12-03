#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStandardPaths>
#include <QStringList>

#include <utility>

namespace {

constexpr auto kDllName = "ferrous_ffi.dll";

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
    m_statsTimer.setInterval(1000);
    connect(&m_statsTimer, &QTimer::timeout, this, &EngineBridge::refreshStatus);

    probe();
}

EngineBridge::~EngineBridge()
{
    // Destroy the engine before the library is released: the DLL must never be
    // unloaded while render/audio/Link threads may still be alive.
    reset();
}

void EngineBridge::reset()
{
    m_statsTimer.stop();

    if (m_engine != nullptr && m_destroy != nullptr) {
        qInfo().noquote() << "[engine] destroying handle" << m_engine;
        m_destroy(m_engine);
    }
    m_engine = nullptr;

    m_versionString = nullptr;
    m_abiVersion = nullptr;
    m_create = nullptr;
    m_destroy = nullptr;
    m_applySettings = nullptr;
    m_settingsJson = nullptr;
    m_setCollection = nullptr;
    m_collectionJson = nullptr;
    m_sceneCountFn = nullptr;
    m_statusJsonFn = nullptr;
    m_lastErrorFn = nullptr;
    m_rendererFn = nullptr;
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
    m_sceneCount = 0;
    m_engineFps = 0.0;
    m_ready = false;
}

void EngineBridge::fail(const QString &status, const QString &detail)
{
    m_status = status;
    m_detail = detail;
    qWarning().noquote() << "[engine]" << status << "\n" << detail;
    emit statusChanged();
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
        fail(QStringLiteral("engine: not built"), detail);
        return;
    }

    // Resolve every symbol explicitly. A symbol mismatch is a hard ABI error,
    // not a reason to keep going with a null function pointer.
    m_versionString = reinterpret_cast<VersionStringFn>(
        m_library->resolve("ferrous_version_string"));
    m_abiVersion = reinterpret_cast<AbiVersionFn>(
        m_library->resolve("ferrous_abi_version"));
    m_create = reinterpret_cast<CreateFn>(m_library->resolve("ferrous_engine_create"));
    m_destroy = reinterpret_cast<DestroyFn>(m_library->resolve("ferrous_engine_destroy"));
    m_applySettings = reinterpret_cast<ApplySettingsFn>(
        m_library->resolve("ferrous_engine_apply_settings"));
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
    m_stringFree = reinterpret_cast<StringFreeFn>(
        m_library->resolve("ferrous_string_free"));
    m_threadLastError = reinterpret_cast<ThreadLastErrorFn>(
        m_library->resolve("ferrous_last_error"));

    struct Symbol {
        const char *name;
        bool resolved;
    };
    const Symbol symbols[] = {
        {"ferrous_abi_version", m_abiVersion != nullptr},
        {"ferrous_version_string", m_versionString != nullptr},
        {"ferrous_engine_create", m_create != nullptr},
        {"ferrous_engine_destroy", m_destroy != nullptr},
        {"ferrous_engine_apply_settings", m_applySettings != nullptr},
        {"ferrous_engine_settings_json", m_settingsJson != nullptr},
        {"ferrous_engine_set_collection", m_setCollection != nullptr},
        {"ferrous_engine_collection_json", m_collectionJson != nullptr},
        {"ferrous_engine_scene_count", m_sceneCountFn != nullptr},
        {"ferrous_engine_status_json", m_statusJsonFn != nullptr},
        {"ferrous_engine_last_error", m_lastErrorFn != nullptr},
        {"ferrous_engine_renderer", m_rendererFn != nullptr},
        {"ferrous_string_free", m_stringFree != nullptr},
        {"ferrous_last_error", m_threadLastError != nullptr},
    };

    QStringList symbolNotes;
    QStringList missing;
    for (const Symbol &symbol : symbols) {
        symbolNotes.append(QString::fromLatin1(symbol.name) + QStringLiteral(": ") +
                           (symbol.resolved ? QStringLiteral("resolved")
                                            : QStringLiteral("missing")));
        if (!symbol.resolved)
            missing.append(QString::fromLatin1(symbol.name));
    }

    if (m_abiVersion == nullptr) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nbut the FFI ABI entry point is missing.\n") +
                         symbolNotes.join(QLatin1Char('\n'));
        fail(QStringLiteral("engine: ABI incomplete"), detail);
        return;
    }

    const quint32 version = m_abiVersion();
    if (version == 0) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nferrous_abi_version() returned 0.\n") +
                         symbolNotes.join(QLatin1Char('\n'));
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
        fail(QStringLiteral("engine: ABI mismatch"), detail);
        return;
    }

    if (!missing.isEmpty()) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nABI %1 matches, but required symbols are missing:\n")
                             .arg(m_abiVersionText);
        detail += missing.join(QStringLiteral(", "));
        detail += QLatin1Char('\n') + symbolNotes.join(QLatin1Char('\n'));
        fail(QStringLiteral("engine: ABI incomplete"), detail);
        return;
    }

    m_ready = true;
    m_engineVersion = m_versionString != nullptr
                          ? QString::fromUtf8(m_versionString()).trimmed()
                          : QStringLiteral("Ferrous engine (ABI %1)").arg(m_abiVersionText);

    qInfo().noquote() << "[engine] loaded" << m_libraryPath;
    qInfo().noquote() << "[engine] version:" << m_engineVersion
                      << "| ABI:" << m_abiVersionText;

    startEngine();
    if (m_engine != nullptr) {
        m_statsTimer.start();
        refreshStatus();
    }
}

void EngineBridge::startEngine()
{
    if (m_create == nullptr || m_destroy == nullptr) {
        fail(QStringLiteral("engine: ABI incomplete"),
             QStringLiteral("create/destroy are not available."));
        return;
    }

    qInfo() << "[engine] ferrous_engine_create() (starts render/audio/Link; may take ~1 s)";
    m_engine = m_create();
    if (m_engine == nullptr) {
        m_lastError = threadError();
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nferrous_engine_create() returned null.");
        if (!m_lastError.isEmpty())
            detail += QStringLiteral("\nferrous_last_error: ") + m_lastError;
        fail(QStringLiteral("engine: create failed"), detail);
        return;
    }
    qInfo().noquote() << "[engine] handle created" << m_engine;

    // ------------------------------------------------------------ settings
    // Do not read the user's live profile. The FFI starts from Settings::default();
    // fetch that document, record it in the temp directory, and push it back
    // through apply_settings to exercise the real whole-settings path.
    QString settingsDocument;
    if (m_settingsJson != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_settingsJson(m_engine, &raw);
        if (code == FERROUS_OK && raw != nullptr) {
            settingsDocument = QString::fromUtf8(raw);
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

    if (m_applySettings != nullptr) {
        const QByteArray utf8 = settingsDocument.toUtf8();
        const qint32 code = m_applySettings(m_engine, utf8.constData());
        m_settingsApplyResult = codeText(code);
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

    // ---------------------------------------------------------- collection
    // Re-apply the engine's own one-scene collection. This is an idempotent
    // set_collection smoke test (the shell never overwrites user data here).
    if (m_collectionJson != nullptr && m_setCollection != nullptr) {
        char *raw = nullptr;
        const qint32 readCode = m_collectionJson(m_engine, &raw);
        if (readCode == FERROUS_OK && raw != nullptr) {
            const qint32 code = m_setCollection(m_engine, raw);
            m_collectionApplyResult = codeText(code);
            if (code == FERROUS_OK) {
                qInfo() << "[engine] set_collection (defaults) -> OK";
            } else {
                m_lastError = engineError();
                qWarning().noquote() << "[engine] set_collection failed:" << codeText(code)
                                     << m_lastError;
            }
        } else {
            m_collectionApplyResult = QStringLiteral("collection_json %1").arg(codeText(readCode));
            qWarning().noquote() << "[engine] collection_json failed:"
                                 << codeText(readCode) << threadError();
        }
        if (raw != nullptr && m_stringFree != nullptr)
            m_stringFree(raw);
    } else {
        m_collectionApplyResult = QStringLiteral("not resolved");
    }

    if (m_sceneCountFn != nullptr)
        m_sceneCount = static_cast<int>(m_sceneCountFn(m_engine));

    m_lastError = engineError();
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
            } else {
                qWarning().noquote() << "[engine] status_json parse error:"
                                     << parseError.errorString();
            }
        } else {
            qWarning().noquote() << "[engine] status_json failed:" << codeText(code)
                                 << threadError();
        }
        if (raw != nullptr)
            m_stringFree(raw);
    }

    if (m_rendererFn != nullptr && m_stringFree != nullptr) {
        char *raw = nullptr;
        if (m_rendererFn(m_engine, &raw) == FERROUS_OK && raw != nullptr) {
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

    QStringList lines;
    lines.append(QStringLiteral("DLL: ") + m_libraryPath);
    lines.append(QStringLiteral("Version: ") + m_engineVersion);
    lines.append(QStringLiteral("ABI: ") + m_abiVersionText);
    lines.append(QStringLiteral("Renderer: ") +
                 (m_renderer.isEmpty() ? QStringLiteral("unknown") : m_renderer));
    lines.append(QStringLiteral("Scenes: %1").arg(m_sceneCount));
    lines.append(QStringLiteral("FPS: %1").arg(m_engineFps, 0, 'f', 1));
    lines.append(QStringLiteral("Settings apply: ") + m_settingsApplyResult +
                 QStringLiteral(" (") + native(m_settingsPath) + QLatin1Char(')'));
    lines.append(QStringLiteral("Collection apply: ") + m_collectionApplyResult);
    lines.append(QStringLiteral("Last error: ") +
                 (m_lastError.isEmpty() ? QStringLiteral("none") : m_lastError));
    m_detail = lines.join(QLatin1Char('\n'));
}
