#include "diagnosticsbridge.h"

#include "configbridge.h"
#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QDirIterator>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonArray>
#include <QJsonObject>
#include <QProcess>
#include <QRegularExpression>
#include <QStandardPaths>
#include <QTimer>

namespace {

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString sizeText(qint64 bytes)
{
    if (bytes < 1024)
        return QStringLiteral("%1 B").arg(bytes);
    if (bytes < 1024 * 1024)
        return QStringLiteral("%1 KiB").arg(QString::number(bytes / 1024.0, 'f', 1));
    return QStringLiteral("%1 MiB").arg(QString::number(bytes / (1024.0 * 1024.0), 'f', 1));
}

// A deliberately fake value used only by --verify. It is long enough for the
// crate's free-text scrubber to look for it, and it is never a real credential.
constexpr char kFixtureKey[] = "FIXTURE-KEY-verify-8b1c0f4e-not-a-secret";

bool readAll(const QString &path, QByteArray *out)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly))
        return false;
    *out = file.readAll();
    return true;
}

} // namespace

DiagnosticsBridge::DiagnosticsBridge(EngineBridge *engine, ConfigBridge *config, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
    , m_config(config)
{
    loadLibrary();
}

DiagnosticsBridge::~DiagnosticsBridge() = default;

bool DiagnosticsBridge::available() const
{
    return m_abiOk && m_abiVersionFn && m_stringFreeFn && m_lastErrorFn && m_previewFn
        && m_writeFn;
}

void DiagnosticsBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_DIAGNOSTICS_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_diagnostics_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_diagnostics_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_diagnostics_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_diagnostics_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_diagnostics_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[diagnostics] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_diagnostics_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-diagnostics-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[diagnostics] library not found; Save diagnostics disabled";
        return;
    }

    m_abiVersionFn = resolveAs<quint32 (*)()>(m_library, "ferrous_diagnostics_abi_version");
    m_versionStringFn =
        resolveAs<const char *(*)()>(m_library, "ferrous_diagnostics_version_string");
    m_lastErrorFn = resolveAs<const char *(*)()>(m_library, "ferrous_diagnostics_last_error");
    m_stringFreeFn = resolveAs<void (*)(char *)>(m_library, "ferrous_diagnostics_string_free");
    m_previewFn = resolveAs<qint32 (*)(const char *, char **)>(m_library,
                                                               "ferrous_diag_preview_json");
    m_writeFn = resolveAs<qint32 (*)(const char *, char **)>(m_library,
                                                             "ferrous_diag_write_bundle");

    if (!m_abiVersionFn || !m_stringFreeFn || !m_lastErrorFn) {
        m_detail = QStringLiteral("Diagnostics DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[diagnostics]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersionFn();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_DIAGNOSTICS_ABI_VERSION) {
        m_detail = QStringLiteral("Diagnostics ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_DIAGNOSTICS_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[diagnostics]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_previewFn)
        missing << QStringLiteral("preview_json");
    if (!m_writeFn)
        missing << QStringLiteral("write_bundle");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Diagnostics DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[diagnostics]" << m_detail;
        return;
    }

    m_versionString = m_versionStringFn ? QString::fromUtf8(m_versionStringFn())
                                        : QStringLiteral("unknown");
    m_abiOk = true;
    qInfo().noquote() << "[diagnostics] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString;
}

QString DiagnosticsBridge::takeError() const
{
    if (!m_lastErrorFn)
        return QString();
    const char *message = m_lastErrorFn();
    return message ? QString::fromUtf8(message) : QString();
}

QString DiagnosticsBridge::totalText() const
{
    return sizeText(m_totalBytes);
}

bool DiagnosticsBridge::canWrite() const
{
    return available() && m_state == QLatin1String("preview") && !m_files.isEmpty()
        && !m_writing;
}

void DiagnosticsBridge::setNotes(const QString &notes)
{
    if (notes == m_notes)
        return;
    m_notes = notes;
    // The consent preview must describe the same config that will be written.
    // Any edit (the notes are part of the bundle) makes it stale until the
    // person refreshes it.
    if (m_state == QLatin1String("preview")) {
        m_state = QStringLiteral("stale");
        emit previewChanged();
    }
    emit notesChanged();
}

QString DiagnosticsBridge::buildConfig()
{
    QJsonObject config;

    QString outputDir = m_outputDir;
    if (outputDir.isEmpty()) {
        const QString documents =
            QStandardPaths::writableLocation(QStandardPaths::DocumentsLocation);
        outputDir = QDir(documents).filePath(QStringLiteral("Ferrous Studio/Diagnostics"));
    }
    config.insert(QStringLiteral("output_dir"), QDir::toNativeSeparators(outputDir));

    if (m_verifyMode && !m_verifySettingsPath.isEmpty()) {
        config.insert(QStringLiteral("settings_path"), QDir::toNativeSeparators(m_verifySettingsPath));
    } else {
        QString text = m_config ? m_config->document() : QString();
        if (text.trimmed().isEmpty() && m_engine)
            text = m_engine->settingsJson();
        const QJsonDocument document = QJsonDocument::fromJson(text.toUtf8());
        if (document.isObject())
            config.insert(QStringLiteral("settings_json"), document.object());
    }

    if (m_engine) {
        const QString renderer = m_engine->renderer();
        if (!renderer.isEmpty())
            config.insert(QStringLiteral("gpu"), renderer);
        config.insert(QStringLiteral("engine_running"), m_engine->running());

        // The engine installs its own rotating file logger on first start (the
        // Qt shell has none), so the bundle carries the real engine tail. The
        // crate turns a missing file into a warning, never a failed write.
        m_logPath = m_engine->logPath();
        if (!m_logPath.isEmpty())
            config.insert(QStringLiteral("log_path"), QDir::toNativeSeparators(m_logPath));

        QJsonObject appState;
        appState.insert(QStringLiteral("engine_state"), m_engine->state());
        appState.insert(QStringLiteral("scenes"), m_engine->sceneCount());
        appState.insert(QStringLiteral("last_error"), m_engine->lastError());
        config.insert(QStringLiteral("app_state"), appState);
    }

    QJsonObject versions;
    versions.insert(QStringLiteral("app"), QCoreApplication::applicationVersion());
    if (m_engine && !m_engine->engineVersion().isEmpty())
        versions.insert(QStringLiteral("ferrous_ffi"), m_engine->engineVersion());
    if (m_config && !m_config->versionString().isEmpty())
        versions.insert(QStringLiteral("config"), m_config->versionString());
    if (!m_versionString.isEmpty())
        versions.insert(QStringLiteral("diagnostics"), m_versionString);
    config.insert(QStringLiteral("versions"), versions);

    if (!m_notes.trimmed().isEmpty())
        config.insert(QStringLiteral("notes"), m_notes);

    return QString::fromUtf8(QJsonDocument(config).toJson(QJsonDocument::Compact));
}

bool DiagnosticsBridge::preview()
{
    if (!available()) {
        m_state = QStringLiteral("error");
        m_errorText = QStringLiteral("Diagnostics bridge unavailable");
        emit previewChanged();
        return false;
    }
    if (m_previewing)
        return false;

    const QString config = buildConfig();
    m_previewing = true;
    m_errorText.clear();
    emit previewChanged();

    int code = 0;
    QString error;
    const bool ok = runPreview(config, &code, &error);
    m_previewing = false;

    if (!ok) {
        m_state = QStringLiteral("error");
        m_errorText = error;
        m_files.clear();
        m_redacted.clear();
        m_warnings.clear();
        qWarning().noquote() << "[diagnostics] preview failed:" << error;
        emit previewChanged();
        return false;
    }

    m_previewConfig = config;
    m_state = QStringLiteral("preview");
    m_writtenPath.clear();
    qInfo().noquote() << "[diagnostics] preview: files=" << m_files.size()
                      << "| total=" << m_totalBytes << "bytes | redacted=" << m_redacted.size()
                      << "| warnings=" << m_warnings.size()
                      << "| destination:" << shortPath(m_outputPath);
    emit previewChanged();
    return true;
}

bool DiagnosticsBridge::runPreview(const QString &config, int *errorCode, QString *errorText)
{
    char *raw = nullptr;
    const QByteArray encoded = config.toUtf8();
    const qint32 code = m_previewFn(encoded.constData(), &raw);
    if (code != FERROUS_DIAGNOSTICS_OK) {
        if (errorCode)
            *errorCode = code;
        if (errorText)
            *errorText = takeError();
        if (raw)
            m_stringFreeFn(raw);
        return false;
    }
    if (!raw) {
        if (errorCode)
            *errorCode = FERROUS_DIAGNOSTICS_E_PANIC;
        if (errorText)
            *errorText = QStringLiteral("preview returned no document");
        return false;
    }

    m_previewJson = QString::fromUtf8(raw);
    m_stringFreeFn(raw);

    const QJsonDocument document = QJsonDocument::fromJson(m_previewJson.toUtf8());
    if (!document.isObject()) {
        if (errorText)
            *errorText = QStringLiteral("preview returned an invalid document");
        return false;
    }
    const QJsonObject root = document.object();

    m_files.clear();
    const auto fileRows = root.value(QStringLiteral("files")).toArray();
    for (const QJsonValue &value : fileRows) {
        const QJsonObject file = value.toObject();
        const qint64 bytes = static_cast<qint64>(file.value(QStringLiteral("bytes")).toDouble());
        m_files.append(QVariantMap{
            {QStringLiteral("path"), file.value(QStringLiteral("path")).toString()},
            {QStringLiteral("bytes"), bytes},
            {QStringLiteral("sizeText"), sizeText(bytes)},
            {QStringLiteral("kind"), file.value(QStringLiteral("kind")).toString()},
        });
    }

    m_redacted.clear();
    const auto redactedRows = root.value(QStringLiteral("redacted_fields")).toArray();
    for (const QJsonValue &value : redactedRows)
        m_redacted << value.toString();

    m_warnings.clear();
    const auto warningRows = root.value(QStringLiteral("warnings")).toArray();
    for (const QJsonValue &value : warningRows)
        m_warnings << value.toString();

    m_totalBytes = root.value(QStringLiteral("total_bytes")).toInt();
    m_maxArchiveBytes = root.value(QStringLiteral("max_archive_bytes")).toInt();
    m_outputPath = root.value(QStringLiteral("output_path")).toString();
    return true;
}

bool DiagnosticsBridge::writeBundle()
{
    if (!available()) {
        m_state = QStringLiteral("error");
        m_errorText = QStringLiteral("Diagnostics bridge unavailable");
        emit previewChanged();
        return false;
    }
    if (m_state != QLatin1String("preview") || m_previewConfig.isEmpty()) {
        m_errorText = QStringLiteral("Read the preview before saving the bundle.");
        emit previewChanged();
        return false;
    }

    const QString config = buildConfig();
    if (config != m_previewConfig) {
        m_errorText = QStringLiteral("The contents changed since the preview. Refresh the "
                                     "preview, then save.");
        emit previewChanged();
        return false;
    }

    char *raw = nullptr;
    const QByteArray encoded = config.toUtf8();
    const qint32 code = m_writeFn(encoded.constData(), &raw);
    if (code != FERROUS_DIAGNOSTICS_OK) {
        const QString error = takeError();
        if (raw)
            m_stringFreeFn(raw);

        if (code == FERROUS_DIAGNOSTICS_E_EXISTS && !m_existsRetry) {
            // The file name has one-second resolution; retry once, exactly as
            // the crate's README recommends, instead of failing the dialog.
            m_existsRetry = true;
            m_writing = true;
            m_errorText = QStringLiteral("A bundle for this second already exists; retrying...");
            emit previewChanged();
            QTimer::singleShot(1100, this, [this]() {
                m_writing = false;
                m_existsRetry = false;
                writeBundle();
            });
            return false;
        }

        m_state = QStringLiteral("error");
        m_errorText = error.isEmpty() ? QStringLiteral("the bundle could not be written") : error;
        qWarning().noquote() << "[diagnostics] write failed:" << m_errorText;
        emit previewChanged();
        return false;
    }

    m_writtenPath = raw ? QString::fromUtf8(raw) : QString();
    if (raw)
        m_stringFreeFn(raw);

    if (m_writtenPath.isEmpty()) {
        m_state = QStringLiteral("error");
        m_errorText = QStringLiteral("the bundle path was empty");
        emit previewChanged();
        return false;
    }

    m_state = QStringLiteral("written");
    m_existsRetry = false;
    m_errorText.clear();
    qInfo().noquote() << "[diagnostics] bundle written: files=" << m_files.size()
                      << "| total=" << m_totalBytes << "bytes | path:"
                      << shortPath(m_writtenPath);
    emit previewChanged();
    return true;
}

bool DiagnosticsBridge::reveal()
{
    if (m_writtenPath.isEmpty())
        return false;
    const QString native = QDir::toNativeSeparators(m_writtenPath);
    return QProcess::startDetached(QStringLiteral("explorer.exe"),
                                   {QStringLiteral("/select,") + native});
}

void DiagnosticsBridge::clear()
{
    m_state = QStringLiteral("idle");
    m_files.clear();
    m_redacted.clear();
    m_warnings.clear();
    m_totalBytes = 0;
    m_maxArchiveBytes = 0;
    m_outputPath.clear();
    m_writtenPath.clear();
    m_previewConfig.clear();
    m_previewJson.clear();
    m_errorText.clear();
    emit previewChanged();
}

QString DiagnosticsBridge::report() const
{
    return QStringLiteral("available=%1 | path=%2 | ABI=%3 | version=%4 | state=%5 | "
                          "files=%6 | total=%7 | redacted=%8 | warnings=%9 | written=%10 "
                          "| log=%11")
        .arg(available() ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_libraryPath.isEmpty() ? QStringLiteral("-") : shortPath(m_libraryPath))
        .arg(m_abiVersionText.isEmpty() ? QStringLiteral("-") : m_abiVersionText)
        .arg(m_versionString.isEmpty() ? QStringLiteral("-") : m_versionString)
        .arg(m_state)
        .arg(m_files.size())
        .arg(m_totalBytes)
        .arg(m_redacted.size())
        .arg(m_warnings.size())
        .arg(m_writtenPath.isEmpty() ? QStringLiteral("no") : QStringLiteral("yes"))
        .arg(m_logPath.isEmpty() ? QStringLiteral("-") : shortPath(m_logPath));
}

QString DiagnosticsBridge::writeSettingsFixtureForVerify(const QString &dir)
{
    if (!m_verifyMode)
        return QString();

    const QString folder = QDir(dir).absolutePath();
    if (!QDir().mkpath(folder))
        return QString();

    QJsonObject encoder;
    encoder.insert(QStringLiteral("encoder"), QStringLiteral("h264_nvenc"));
    encoder.insert(QStringLiteral("rate_control"), QStringLiteral("Cbr"));
    encoder.insert(QStringLiteral("bitrate_kbps"), 6000);

    QJsonObject stream;
    stream.insert(QStringLiteral("server"), QStringLiteral("rtmp://live.invalid.example/app"));
    stream.insert(QStringLiteral("key"), QString::fromLatin1(kFixtureKey));
    stream.insert(QStringLiteral("encoder"), encoder);

    QJsonObject record;
    record.insert(QStringLiteral("folder"), QStringLiteral("C:/FerrousVerify/recordings"));
    record.insert(QStringLiteral("format"), QStringLiteral("mkv"));

    QJsonObject video;
    video.insert(QStringLiteral("base_width"), 1920);
    video.insert(QStringLiteral("base_height"), 1080);
    video.insert(QStringLiteral("fps"), 60);

    QJsonObject settings;
    settings.insert(QStringLiteral("video"), video);
    settings.insert(QStringLiteral("stream"), stream);
    settings.insert(QStringLiteral("record"), record);

    const QString path = QDir(folder).filePath(QStringLiteral("diagnostics-verify-settings.json"));
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate))
        return QString();
    file.write(QJsonDocument(settings).toJson(QJsonDocument::Indented));
    file.close();

    m_verifySettingsPath = path;
    return path;
}

QString DiagnosticsBridge::verifyBundleScan()
{
    if (!m_verifyMode)
        return QStringLiteral("verify only");
    if (m_writtenPath.isEmpty())
        return QStringLiteral("no bundle written");

    // 1. The archive's member list must equal the previewed list.
    QProcess listProcess;
    listProcess.setProgram(QStringLiteral("tar"));
    listProcess.setArguments({QStringLiteral("-tf"), QDir::toNativeSeparators(m_writtenPath)});
    listProcess.start();
    if (!listProcess.waitForFinished(10000)) {
        listProcess.kill();
        return QStringLiteral("tar -tf timed out");
    }
    if (listProcess.exitCode() != 0)
        return QStringLiteral("tar -tf failed: %1")
            .arg(QString::fromLocal8Bit(listProcess.readAllStandardError()).trimmed());

    QStringList members;
    const QString listing = QString::fromLocal8Bit(listProcess.readAllStandardOutput());
    for (const QString &line : listing.split(QLatin1Char('\n'), Qt::SkipEmptyParts)) {
        const QString name = line.trimmed();
        if (name.isEmpty() || name.endsWith(QLatin1Char('/')))
            continue;
        members << name;
    }

    QStringList previewed;
    for (const QVariant &value : m_files)
        previewed << value.toMap().value(QStringLiteral("path")).toString();
    members.sort();
    previewed.sort();

    QStringList missing;
    for (const QString &name : previewed) {
        if (!members.contains(name))
            missing << name;
    }
    QStringList extra;
    for (const QString &name : members) {
        if (!previewed.contains(name))
            extra << name;
    }

    // 2. Extract and scan every member plus the preview JSON for the fixture
    //    key. Deflate hides plain text, so the extracted bytes are the proof.
    const QString extractDir = QDir(m_outputDir).filePath(QStringLiteral("_verify-extract"));
    QDir(extractDir).removeRecursively();
    QDir().mkpath(extractDir);

    QProcess extractProcess;
    extractProcess.setProgram(QStringLiteral("tar"));
    extractProcess.setArguments({QStringLiteral("-xf"), QDir::toNativeSeparators(m_writtenPath),
                                 QStringLiteral("-C"), QDir::toNativeSeparators(extractDir)});
    extractProcess.start();
    if (!extractProcess.waitForFinished(10000)) {
        extractProcess.kill();
        QDir(extractDir).removeRecursively();
        return QStringLiteral("tar -xf timed out");
    }
    if (extractProcess.exitCode() != 0) {
        const QString error = QString::fromLocal8Bit(extractProcess.readAllStandardError()).trimmed();
        QDir(extractDir).removeRecursively();
        return QStringLiteral("tar -xf failed: %1").arg(error);
    }

    const QByteArray needle = QByteArray(kFixtureKey);
    int scanned = 0;
    qint64 scannedBytes = 0;
    bool keyFound = m_previewJson.toUtf8().contains(needle);
    int logMembers = 0;
    int logEngineLines = 0;
    QString firstLogMember;
    QString firstEngineLine;
    // The engine's own logger writes `<UTC> LEVEL target: message` (see
    // ferrous-engine/src/logging.rs). Qt's qInfo never writes to this file, so a
    // matching line is proof the tail came from the engine, not the shell.
    const QRegularExpression engineLine(
        QStringLiteral("^\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}:\\d{2}Z\\s+"
                       "(TRACE|DEBUG|INFO|WARN|ERROR)\\s+\\S+: "));
    QDirIterator iterator(extractDir, QDirIterator::Subdirectories);
    while (iterator.hasNext()) {
        const QString path = iterator.next();
        if (!iterator.fileInfo().isFile())
            continue;
        QByteArray bytes;
        if (!readAll(path, &bytes))
            continue;
        ++scanned;
        scannedBytes += bytes.size();
        if (bytes.contains(needle))
            keyFound = true;
        const QString relative = QDir::fromNativeSeparators(
            QDir(extractDir).relativeFilePath(path));
        if (relative.startsWith(QStringLiteral("logs/"))
            && relative.endsWith(QStringLiteral(".tail.txt"))) {
            ++logMembers;
            if (firstLogMember.isEmpty())
                firstLogMember = relative;
            const QStringList lines = QString::fromUtf8(bytes).split(QLatin1Char('\n'));
            for (const QString &line : lines) {
                if (engineLine.match(line).hasMatch()) {
                    ++logEngineLines;
                    if (firstEngineLine.isEmpty())
                        firstEngineLine = line.trimmed();
                    break;
                }
            }
        }
    }
    QDir(extractDir).removeRecursively();

    return QStringLiteral("members=%1 | preview=%2 | match=%3 | missing=%4 | extra=%5 | "
                          "scanned=%6 | scanned_bytes=%7 | key_found=%8 | key_redacted=%9 | "
                          "log_members=%10 | log_engine_lines=%11 | log_member=%12 | "
                          "log_first_line=%13")
        .arg(members.size())
        .arg(previewed.size())
        .arg(missing.isEmpty() && extra.isEmpty() ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(missing.isEmpty() ? QStringLiteral("-") : missing.join(QLatin1Char(',')))
        .arg(extra.isEmpty() ? QStringLiteral("-") : extra.join(QLatin1Char(',')))
        .arg(scanned)
        .arg(scannedBytes)
        .arg(keyFound ? QStringLiteral("YES") : QStringLiteral("no"))
        .arg(m_redacted.contains(QStringLiteral("settings.stream.key")) ? QStringLiteral("yes")
                                                                       : QStringLiteral("no"))
        .arg(logMembers)
        .arg(logEngineLines)
        .arg(firstLogMember.isEmpty() ? QStringLiteral("-") : firstLogMember)
        .arg(firstEngineLine.isEmpty() ? QStringLiteral("-") : firstEngineLine);
}
