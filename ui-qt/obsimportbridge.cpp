#include "obsimportbridge.h"

#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QRunnable>
#include <QSaveFile>
#include <QUrl>

namespace {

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

QString localPath(const QString &path)
{
    if (path.startsWith(QLatin1String("file:"), Qt::CaseInsensitive))
        return QUrl(path).toLocalFile();
    return path;
}

QString clipped(const QString &text)
{
    if (text.size() <= kMaxErrorMessage)
        return text;
    return text.left(kMaxErrorMessage) + QStringLiteral("...");
}

// One short task for the dedicated pool. Capturing `this` is safe because the
// destructor clears the queue and waits for the only worker before returning.
class FunctionRunnable final : public QRunnable
{
public:
    explicit FunctionRunnable(std::function<void()> work)
        : m_work(std::move(work))
    {
        setAutoDelete(true);
    }

    void run() override
    {
        if (m_work)
            m_work();
    }

private:
    std::function<void()> m_work;
};

} // namespace

ObsImportBridge::ObsImportBridge(EngineBridge *engine, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
{
    m_pool.setMaxThreadCount(1);
    m_pool.setExpiryTimeout(-1);
    loadLibrary();
}

ObsImportBridge::~ObsImportBridge()
{
    m_pool.clear();
    if (!m_pool.waitForDone(5000))
        qWarning() << "[obsimport] worker did not finish before teardown";
}

bool ObsImportBridge::available() const
{
    return m_abiOk && m_abiVersionFn && m_stringFreeFn && m_lastErrorFn && m_detectFn
        && m_scanFn && m_importFileFn && m_applyProfileOntoFn;
}

void ObsImportBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_OBSIMPORT_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_obsimport_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_obsimport_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_obsimport_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_obsimport_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_obsimport_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[obsimport] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_obsimport_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-obsimport-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[obsimport] library not found; OBS import disabled";
        return;
    }

    m_abiVersionFn = resolveAs<quint32 (*)()>(m_library, "ferrous_obsimport_abi_version");
    m_versionStringFn =
        resolveAs<const char *(*)()>(m_library, "ferrous_obsimport_version_string");
    m_stringFreeFn = resolveAs<void (*)(char *)>(m_library, "ferrous_obsimport_string_free");
    m_lastErrorFn = resolveAs<const char *(*)()>(m_library, "ferrous_obsimport_last_error");
    m_detectFn = resolveAs<qint32 (*)(char **)>(m_library, "ferrous_obs_detect_json");
    m_scanFn = resolveAs<qint32 (*)(const char *, char **)>(m_library, "ferrous_obs_scan_json");
    m_importFileFn = resolveAs<qint32 (*)(const char *, char **)>(m_library,
                                                                  "ferrous_obs_import_file");
    m_applyProfileOntoFn =
        resolveAs<qint32 (*)(const char *, const char *, char **)>(
            m_library, "ferrous_obs_apply_profile_onto");

    if (!m_abiVersionFn || !m_stringFreeFn || !m_lastErrorFn) {
        m_detail = QStringLiteral("OBS import DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[obsimport]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersionFn();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_OBSIMPORT_ABI_VERSION) {
        m_detail = QStringLiteral("OBS import ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_OBSIMPORT_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[obsimport]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_detectFn)
        missing << QStringLiteral("detect_json");
    if (!m_scanFn)
        missing << QStringLiteral("scan_json");
    if (!m_importFileFn)
        missing << QStringLiteral("import_file");
    if (!m_applyProfileOntoFn)
        missing << QStringLiteral("apply_profile_onto");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("OBS import DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[obsimport]" << m_detail;
        return;
    }

    m_versionString = m_versionStringFn ? QString::fromUtf8(m_versionStringFn())
                                        : QStringLiteral("unknown");
    m_abiOk = true;
    qInfo().noquote() << "[obsimport] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString;
}

QString ObsImportBridge::takeError() const
{
    if (!m_lastErrorFn)
        return QString();
    const char *message = m_lastErrorFn();
    if (!message)
        return QString();
    return clipped(QString::fromUtf8(message));
}

void ObsImportBridge::detect()
{
    if (!available()) {
        m_detectText = QStringLiteral("OBS import bridge unavailable");
        emit installChanged();
        return;
    }
    if (m_busy)
        return;

    m_busy = true;
    emit stateChanged();
    m_pool.start(new FunctionRunnable([this]() {
        char *raw = nullptr;
        const qint32 code = m_detectFn(&raw);
        const QString json = raw ? QString::fromUtf8(raw) : QString();
        if (raw)
            m_stringFreeFn(raw);
        const QString error = code == FERROUS_OBSIMPORT_OK ? QString() : takeError();
        QMetaObject::invokeMethod(
            this,
            [this, code, json, error]() {
                m_busy = false;
                emit stateChanged();
                handleDetect(code, json, error);
            },
            Qt::QueuedConnection);
    }));
}

void ObsImportBridge::scan(const QString &rootPath)
{
    if (!available()) {
        m_detectText = QStringLiteral("OBS import bridge unavailable");
        emit installChanged();
        return;
    }
    if (m_busy)
        return;

    const QByteArray root = localPath(rootPath).toUtf8();
    m_busy = true;
    emit stateChanged();
    m_pool.start(new FunctionRunnable([this, root]() {
        char *raw = nullptr;
        const qint32 code = m_scanFn(root.constData(), &raw);
        const QString json = raw ? QString::fromUtf8(raw) : QString();
        if (raw)
            m_stringFreeFn(raw);
        const QString error = code == FERROUS_OBSIMPORT_OK ? QString() : takeError();
        QMetaObject::invokeMethod(
            this,
            [this, code, json, error]() {
                m_busy = false;
                emit stateChanged();
                handleDetect(code, json, error);
            },
            Qt::QueuedConnection);
    }));
}

void ObsImportBridge::handleDetect(qint32 code, const QString &json, const QString &error)
{
    m_installFound = false;
    m_installRoot.clear();
    m_collections.clear();
    m_profiles.clear();
    m_collectionIndex = -1;

    if (code != FERROUS_OBSIMPORT_OK) {
        m_detectText = error.isEmpty() ? QStringLiteral("OBS detection failed") : error;
        qWarning().noquote() << "[obsimport] detect failed:" << m_detectText;
        emit installChanged();
        return;
    }

    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        m_detectText = QStringLiteral("OBS detection returned an invalid document");
        emit installChanged();
        return;
    }

    const QJsonObject root = document.object();
    m_installFound = root.value(QStringLiteral("found")).toBool();
    const QJsonObject install = root.value(QStringLiteral("install")).toObject();
    m_installRoot = install.value(QStringLiteral("root")).toString();

    const QJsonArray scenes = install.value(QStringLiteral("scenes")).toArray();
    for (const QJsonValue &value : scenes) {
        const QJsonObject entry = value.toObject();
        m_collections.append(QVariantMap{
            {QStringLiteral("name"), entry.value(QStringLiteral("name")).toString()},
            {QStringLiteral("path"), entry.value(QStringLiteral("path")).toString()},
        });
    }

    const QJsonArray profiles = install.value(QStringLiteral("profiles")).toArray();
    for (const QJsonValue &value : profiles) {
        const QJsonObject entry = value.toObject();
        m_profiles.append(QVariantMap{
            {QStringLiteral("name"), entry.value(QStringLiteral("name")).toString()},
            {QStringLiteral("path"), entry.value(QStringLiteral("path")).toString()},
        });
    }

    if (m_installFound) {
        m_detectText = QStringLiteral("OBS data folder: %1  -  %2 collection(s), %3 profile(s)")
                           .arg(shortPath(m_installRoot))
                           .arg(m_collections.size())
                           .arg(m_profiles.size());
    } else {
        m_detectText = QStringLiteral("OBS Studio was not found (no %APPDATA%\\obs-studio). "
                                      "Browse a scene collection file or pick a portable "
                                      "OBS data folder.");
    }

    qInfo().noquote() << "[obsimport] detect: found=" << m_installFound
                      << "| root:" << shortPath(m_installRoot)
                      << "| collections:" << m_collections.size()
                      << "| profiles:" << m_profiles.size();
    emit installChanged();
}

bool ObsImportBridge::selectCollection(int index)
{
    if (index < 0 || index >= m_collections.size()) {
        m_reportError = QStringLiteral("no OBS collection selected");
        emit reportChanged();
        return false;
    }
    m_collectionIndex = index;
    emit installChanged();
    const QVariantMap entry = m_collections.at(index).toMap();
    return importFile(entry.value(QStringLiteral("path")).toString());
}

bool ObsImportBridge::importFile(const QString &path)
{
    const QString local = localPath(path);
    if (local.trimmed().isEmpty()) {
        m_reportError = QStringLiteral("no collection file given");
        emit reportChanged();
        return false;
    }
    if (!available()) {
        m_reportError = QStringLiteral("OBS import bridge unavailable");
        emit reportChanged();
        return false;
    }
    if (m_busy)
        return false;

    const QByteArray encoded = local.toUtf8();
    m_busy = true;
    m_previewPath = local;
    m_reportError.clear();
    emit stateChanged();
    emit reportChanged();

    m_pool.start(new FunctionRunnable([this, encoded]() {
        char *raw = nullptr;
        const qint32 code = m_importFileFn(encoded.constData(), &raw);
        const QString json = raw ? QString::fromUtf8(raw) : QString();
        if (raw)
            m_stringFreeFn(raw);
        const QString error = code == FERROUS_OBSIMPORT_OK ? QString() : takeError();
        QMetaObject::invokeMethod(
            this,
            [this, code, json, error]() {
                m_busy = false;
                emit stateChanged();
                handleImport(code, json, error);
            },
            Qt::QueuedConnection);
    }));
    return true;
}

void ObsImportBridge::handleImport(qint32 code, const QString &json, const QString &error)
{
    m_pendingCollectionJson.clear();
    m_reportName.clear();
    m_counts.clear();
    m_sources.clear();
    m_unsupported.clear();
    m_skipped.clear();
    m_warnings.clear();
    m_reportSummary.clear();
    m_importState = QStringLiteral("idle");
    m_importText.clear();
    m_mappedCount = 0;
    m_unsupportedCount = 0;

    if (code != FERROUS_OBSIMPORT_OK) {
        m_reportError = error.isEmpty() ? QStringLiteral("import failed") : error;
        qWarning().noquote() << "[obsimport] import failed:" << m_reportError;
        emit reportChanged();
        emit importChanged();
        return;
    }

    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        m_reportError = QStringLiteral("import returned an invalid document");
        emit reportChanged();
        return;
    }

    const QJsonObject root = document.object();
    const QJsonObject collection = root.value(QStringLiteral("collection")).toObject();
    const QJsonObject report = root.value(QStringLiteral("report")).toObject();

    m_pendingCollectionJson = QString::fromUtf8(
        QJsonDocument(collection).toJson(QJsonDocument::Compact));
    m_reportName = report.value(QStringLiteral("collection_name")).toString();
    if (m_reportName.isEmpty())
        m_reportName = QStringLiteral("OBS collection");

    m_counts = report.value(QStringLiteral("counts")).toObject().toVariantMap();
    m_mappedCount = m_counts.value(QStringLiteral("mapped")).toInt();
    m_unsupportedCount = m_counts.value(QStringLiteral("unsupported")).toInt();

    const QJsonArray sourceRows = report.value(QStringLiteral("sources")).toArray();
    for (const QJsonValue &value : sourceRows) {
        const QJsonObject row = value.toObject();
        const QString status = row.value(QStringLiteral("status")).toString();
        const bool bridged = row.value(QStringLiteral("bridged")).toBool();
        QStringList notes;
        const QJsonArray noteRows = row.value(QStringLiteral("notes")).toArray();
        for (const QJsonValue &note : noteRows)
            notes << note.toString();

        QVariantMap item{
            {QStringLiteral("scene"), row.value(QStringLiteral("scene")).toString()},
            {QStringLiteral("item"), row.value(QStringLiteral("item")).toString()},
            {QStringLiteral("obsKind"), row.value(QStringLiteral("obs_kind")).toString()},
            {QStringLiteral("ferrousKind"), row.value(QStringLiteral("ferrous_kind")).toString()},
            {QStringLiteral("label"), row.value(QStringLiteral("label")).toString()},
            {QStringLiteral("status"), status},
            {QStringLiteral("mapped"), status == QLatin1String("mapped")},
            {QStringLiteral("bridged"), bridged},
            {QStringLiteral("itemId"), row.value(QStringLiteral("item_id")).toVariant()},
            {QStringLiteral("reason"), row.value(QStringLiteral("reason")).toString()},
            {QStringLiteral("notes"), notes},
        };
        m_sources.append(item);
        if (status == QLatin1String("unsupported"))
            m_unsupported.append(item);
    }

    const QJsonArray skippedRows = report.value(QStringLiteral("skipped")).toArray();
    for (const QJsonValue &value : skippedRows) {
        const QJsonObject row = value.toObject();
        QStringList scenes;
        const QJsonArray sceneRows = row.value(QStringLiteral("scenes")).toArray();
        for (const QJsonValue &scene : sceneRows)
            scenes << scene.toString();
        m_skipped.append(QVariantMap{
            {QStringLiteral("kind"), row.value(QStringLiteral("kind")).toString()},
            {QStringLiteral("item"), row.value(QStringLiteral("item")).toString()},
            {QStringLiteral("what"), row.value(QStringLiteral("what")).toString()},
            {QStringLiteral("scenes"), scenes},
            {QStringLiteral("reason"), row.value(QStringLiteral("reason")).toString()},
            {QStringLiteral("message"), row.value(QStringLiteral("message")).toString()},
        });
    }

    const QJsonArray warningRows = report.value(QStringLiteral("warnings")).toArray();
    for (const QJsonValue &value : warningRows) {
        if (value.isString()) {
            m_warnings << value.toString();
        } else {
            const QJsonObject row = value.toObject();
            const QString message = row.value(QStringLiteral("message")).toString();
            const QString codeText = row.value(QStringLiteral("code")).toString();
            m_warnings << (codeText.isEmpty() ? message
                                              : QStringLiteral("%1: %2").arg(codeText, message));
        }
    }

    m_reportSummary = QStringLiteral("%1 scene(s), %2 item(s), %3 mapped, %4 unsupported, "
                                     "%5 skipped, %6 warning(s)")
                          .arg(m_counts.value(QStringLiteral("scenes")).toInt())
                          .arg(m_counts.value(QStringLiteral("items")).toInt())
                          .arg(m_mappedCount)
                          .arg(m_unsupportedCount)
                          .arg(m_skipped.size())
                          .arg(m_warnings.size());
    m_reportError.clear();

    // Keep the list in sync with what is on screen: a file picked with Browse
    // (or a verify fixture) appears as the selected collection.
    if (!m_previewPath.isEmpty()) {
        int existing = -1;
        for (int i = 0; i < m_collections.size(); ++i) {
            if (m_collections.at(i).toMap().value(QStringLiteral("path")).toString()
                == m_previewPath) {
                existing = i;
                break;
            }
        }
        if (existing < 0) {
            m_collections.append(QVariantMap{
                {QStringLiteral("name"), m_reportName},
                {QStringLiteral("path"), m_previewPath},
            });
            existing = m_collections.size() - 1;
        }
        m_collectionIndex = existing;
        emit installChanged();
    }

    qInfo().noquote() << "[obsimport] preview:" << m_reportName << "|" << m_reportSummary;
    emit reportChanged();
    emit importChanged();
}

void ObsImportBridge::clearPreview()
{
    m_pendingCollectionJson.clear();
    m_reportName.clear();
    m_counts.clear();
    m_sources.clear();
    m_unsupported.clear();
    m_skipped.clear();
    m_warnings.clear();
    m_reportSummary.clear();
    m_reportError.clear();
    m_previewPath.clear();
    m_mappedCount = 0;
    m_unsupportedCount = 0;
    m_collectionIndex = -1;
    m_importState = QStringLiteral("idle");
    m_importText.clear();
    emit reportChanged();
    emit importChanged();
    emit installChanged();
}

bool ObsImportBridge::confirmImport()
{
    if (m_pendingCollectionJson.isEmpty()) {
        m_importState = QStringLiteral("failed");
        m_importText = QStringLiteral("Review a collection before importing it.");
        emit importChanged();
        return false;
    }
    if (!m_engine) {
        m_importState = QStringLiteral("failed");
        m_importText = QStringLiteral("Engine bridge unavailable.");
        emit importChanged();
        return false;
    }

    const bool accepted = m_engine->setCollectionJson(m_pendingCollectionJson);
    if (accepted) {
        m_importState = QStringLiteral("imported");
        m_importText = QStringLiteral("Imported \"%1\" - %2 scene(s). The live collection was "
                                      "re-read from the engine.")
                           .arg(m_reportName)
                           .arg(m_counts.value(QStringLiteral("scenes")).toInt());
        qInfo().noquote() << "[obsimport] confirmed:" << m_reportName << "|"
                          << m_reportSummary;
    } else {
        m_importState = QStringLiteral("failed");
        m_importText = QStringLiteral("The engine refused the collection: %1")
                           .arg(m_engine->collectionStatus());
        qWarning().noquote() << "[obsimport] confirm failed:"
                             << m_engine->collectionStatus();
    }
    emit importChanged();
    return accepted;
}

bool ObsImportBridge::applyProfile(int index)
{
    if (!available()) {
        m_profileState = QStringLiteral("failed");
        m_profileText = QStringLiteral("OBS import bridge unavailable.");
        emit profileChanged();
        return false;
    }
    if (index < 0 || index >= m_profiles.size()) {
        m_profileState = QStringLiteral("failed");
        m_profileText = QStringLiteral("No OBS profile selected.");
        emit profileChanged();
        return false;
    }
    if (!m_engine || !m_engine->ready() || !m_engine->running()) {
        m_profileState = QStringLiteral("failed");
        m_profileText = QStringLiteral("The engine must be running to merge a profile.");
        emit profileChanged();
        return false;
    }

    const QString dir = m_profiles.at(index).toMap().value(QStringLiteral("path")).toString();
    const QString settings = m_engine->settingsJson();
    if (settings.trimmed().isEmpty()) {
        m_profileState = QStringLiteral("failed");
        m_profileText = QStringLiteral("The engine settings document is empty.");
        emit profileChanged();
        return false;
    }

    const QByteArray dirUtf8 = dir.toUtf8();
    const QByteArray settingsUtf8 = settings.toUtf8();
    m_profileState = QStringLiteral("applying");
    m_profileText = QStringLiteral("Reading profile incognito (the key is never read)...");
    emit profileChanged();

    m_pool.start(new FunctionRunnable([this, dirUtf8, settingsUtf8]() {
        char *raw = nullptr;
        const qint32 code =
            m_applyProfileOntoFn(dirUtf8.constData(), settingsUtf8.constData(), &raw);
        const QString json = raw ? QString::fromUtf8(raw) : QString();
        if (raw)
            m_stringFreeFn(raw);
        const QString error = code == FERROUS_OBSIMPORT_OK ? QString() : takeError();
        QMetaObject::invokeMethod(
            this,
            [this, code, json, error]() { handleProfile(code, json, error); },
            Qt::QueuedConnection);
    }));
    return true;
}

void ObsImportBridge::handleProfile(qint32 code, const QString &json, const QString &error)
{
    m_profileApplied.clear();
    m_profileWarnings.clear();

    if (code != FERROUS_OBSIMPORT_OK) {
        m_profileState = QStringLiteral("failed");
        m_profileText = error.isEmpty() ? QStringLiteral("profile import failed") : error;
        qWarning().noquote() << "[obsimport] profile failed:" << m_profileText;
        emit profileChanged();
        return;
    }

    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        m_profileState = QStringLiteral("failed");
        m_profileText = QStringLiteral("profile import returned an invalid document");
        emit profileChanged();
        return;
    }

    const QJsonObject root = document.object();
    const QJsonArray applied = root.value(QStringLiteral("applied")).toArray();
    for (const QJsonValue &value : applied)
        m_profileApplied << value.toString();
    const QJsonArray warnings = root.value(QStringLiteral("warnings")).toArray();
    for (const QJsonValue &value : warnings)
        m_profileWarnings << value.toString();

    const QJsonObject settings = root.value(QStringLiteral("settings")).toObject();
    if (settings.isEmpty() || !m_engine) {
        m_profileState = QStringLiteral("failed");
        m_profileText = QStringLiteral("the profile produced no settings document");
        emit profileChanged();
        return;
    }

    m_engine->applySettingsAsync(
        QString::fromUtf8(QJsonDocument(settings).toJson(QJsonDocument::Compact)));
    m_profileState = QStringLiteral("applied");
    m_profileText = QStringLiteral("Profile merged into the current settings and queued: "
                                   "%1 value(s) applied, %2 warning(s). Enter the stream key "
                                   "in Settings > Stream.")
                        .arg(m_profileApplied.size())
                        .arg(m_profileWarnings.size());
    qInfo().noquote() << "[obsimport] profile applied: values=" << m_profileApplied.size()
                      << "| warnings=" << m_profileWarnings.size()
                      << "| settings queued through apply_settings_async";
    emit profileChanged();
}

QString ObsImportBridge::report() const
{
    return QStringLiteral("available=%1 | path=%2 | ABI=%3 | version=%4 | busy=%5 | "
                          "found=%6 | collections=%7 | profiles=%8 | preview=%9 | "
                          "import=%10")
        .arg(available() ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_libraryPath.isEmpty() ? QStringLiteral("-") : shortPath(m_libraryPath))
        .arg(m_abiVersionText.isEmpty() ? QStringLiteral("-") : m_abiVersionText)
        .arg(m_versionString.isEmpty() ? QStringLiteral("-") : m_versionString)
        .arg(m_busy ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_installFound ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_collections.size())
        .arg(m_profiles.size())
        .arg(hasReport() ? m_reportSummary : QStringLiteral("-"))
        .arg(m_importState);
}

QString ObsImportBridge::writeFixtureForVerify(const QString &dir)
{
    if (!m_verifyMode)
        return QString();

    const QString folder = QDir(dir).absolutePath();
    if (!QDir().mkpath(folder))
        return QString();

    static const char *kFixture = R"JSON({
  "name": "Ferrous Verify Import",
  "current_scene": "Main",
  "current_transition": "Fade",
  "transition_duration": 300,
  "scene_order": [{"name": "Main"}],
  "transitions": [{"name": "Fade", "id": "fade_transition", "settings": {}}],
  "sources": [
    {"id": "scene", "name": "Main", "settings": {"items": [
      {"name": "Webcam", "visible": true, "pos": {"x": 10.0, "y": 20.0}, "scale": {"x": 1.0, "y": 1.0}, "align": 5, "rot": 0.0},
      {"name": "Visualizer", "visible": true, "pos": {"x": 40.0, "y": 60.0}, "scale": {"x": 1.0, "y": 1.0}, "align": 5, "rot": 0.0},
      {"name": "Slides", "visible": true, "pos": {"x": 0.0, "y": 0.0}, "scale": {"x": 1.0, "y": 1.0}, "align": 5, "rot": 0.0},
      {"name": "Plain", "visible": true, "pos": {"x": 0.0, "y": 0.0}, "scale": {"x": 1.0, "y": 1.0}, "align": 5, "rot": 0.0}
    ]}},
    {"id": "dshow_input", "name": "Webcam", "settings": {"video_device_id": "default"}},
    {"id": "spectralizer", "name": "Visualizer", "settings": {"bars": 64}},
    {"id": "slideshow", "name": "Slides", "settings": {"files": []}},
    {"id": "color_source_v3", "name": "Plain", "settings": {"color": 4278190335, "width": 640, "height": 360}}
  ]
})JSON";

    const QString path = QDir(folder).filePath(QStringLiteral("obs-verify-collection.json"));
    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly))
        return QString();
    file.write(QByteArray(kFixture));
    if (!file.commit())
        return QString();
    return path;
}
