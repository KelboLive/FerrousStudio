#include "profilestore.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonParseError>
#include <QLockFile>
#include <QSaveFile>
#include <QSessionManager>
#include <QRegularExpression>
#include <QStandardPaths>
#include <QStringList>

namespace {

constexpr int kStoreFormat = 1;
constexpr int kSettingsDebounceMs = 1000;
constexpr int kCollectionDebounceMs = 2000;
constexpr int kMaxLayoutRev = 2;

const char *kProfilesDir = "profiles";
const char *kCollectionsDir = "collections";
const char *kActiveFile = "active.json";
const char *kManifestFile = "profile-state.json";
const char *kLockFile = "qt-shell.lock";

QString nativePath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString shortPath(const QString &path)
{
    const QFileInfo info(path);
    return info.fileName().isEmpty() ? nativePath(path) : info.fileName();
}

} // namespace

ProfileStore::ProfileStore(QObject *parent)
    : QObject(parent)
{
    resolveRoot(QString());
    m_settingsTimer.setSingleShot(true);
    m_settingsTimer.setInterval(kSettingsDebounceMs);
    m_collectionTimer.setSingleShot(true);
    m_collectionTimer.setInterval(kCollectionDebounceMs);

    connect(&m_settingsTimer, &QTimer::timeout, this, [this]() {
        QString error;
        if (!flush(&error) && !error.isEmpty())
            warnOnce(QStringLiteral("settings-write-failed"), error);
    });
    connect(&m_collectionTimer, &QTimer::timeout, this, [this]() {
        QString error;
        if (!flush(&error) && !error.isEmpty())
            warnOnce(QStringLiteral("collection-write-failed"), error);
    });

    if (QCoreApplication *app = QCoreApplication::instance()) {
        connect(app, &QCoreApplication::aboutToQuit, this, [this]() {
            QString error;
            flush(&error);
        });
        if (auto *gui = qobject_cast<QGuiApplication *>(app)) {
            connect(gui, &QGuiApplication::commitDataRequest, this,
                    [this](QSessionManager &) {
                        QString error;
                        flush(&error);
                    });
        }
    }
}

ProfileStore::ProfileStore(const QString &root, QObject *parent)
    : ProfileStore(parent)
{
    resolveRoot(root);
}

ProfileStore::~ProfileStore()
{
    QString ignored;
    flush(&ignored);
    delete m_lock;
    m_lock = nullptr;
}

void ProfileStore::resolveRoot(const QString &explicitRoot)
{
    if (!explicitRoot.trimmed().isEmpty()) {
        m_root = QDir::cleanPath(QFileInfo(explicitRoot).absoluteFilePath());
    } else {
        const QString override = qEnvironmentVariable("FERROUS_QT_PROFILE_DIR").trimmed();
        if (!override.isEmpty())
            m_root = QDir::cleanPath(QFileInfo(override).absoluteFilePath());
        else
            m_root = QStandardPaths::writableLocation(QStandardPaths::AppDataLocation);
    }
    m_profilesDir = QDir(m_root).filePath(QString::fromLatin1(kProfilesDir));
    m_collectionsDir = QDir(m_root).filePath(QString::fromLatin1(kCollectionsDir));
    m_appVersion = QCoreApplication::applicationVersion();
    if (m_appVersion.isEmpty())
        m_appVersion = QStringLiteral("0.2.0");
}

bool ProfileStore::open()
{
    const bool dirsReady = QDir().mkpath(m_profilesDir) && QDir().mkpath(m_collectionsDir);
    if (!dirsReady) {
        m_readOnly = true;
        warnOnce(QStringLiteral("store-unwritable"),
                 QStringLiteral("The profile folder %1 could not be created; this session "
                                "will not save settings or scenes.")
                     .arg(nativePath(m_root)));
    }

    if (!acquireLock()) {
        m_readOnly = true;
        warnOnce(QStringLiteral("store-locked"),
                 QStringLiteral("Another Ferrous Qt window has the profile open (%1); this "
                                "window loaded the same content but changes will not be saved.")
                     .arg(nativePath(m_root)));
    }

    loadManifest();
    loadActive();
    loadSettings();
    loadCollection();

    qInfo().noquote() << "[profile] store" << nativePath(m_root)
                      << "| profile:" << m_profileName
                      << "| collection:" << m_collectionName
                      << "| origin:" << m_origin
                      << "| format:" << m_storeFormat
                      << "| read-only:" << (m_readOnly ? "yes" : "no")
                      << "| settings:" << m_settingsCurrent.size() << "bytes"
                      << "| collection:" << m_collectionCurrent.size() << "bytes";
    return true;
}

bool ProfileStore::acquireLock()
{
    if (m_lock != nullptr)
        return true;
    m_lock = new QLockFile(QDir(m_root).filePath(QString::fromLatin1(kLockFile)));
    // A crashed shell's lock is recovered the same way QtLockFile handles a
    // dead PID; a live second instance keeps it, which is what read-only means.
    m_lock->setStaleLockTime(30000);
    return m_lock->tryLock(0);
}

void ProfileStore::loadManifest()
{
    const QString path = manifestPath();
    bool ok = false;
    const QByteArray bytes = readAll(path, &ok);
    if (!ok)
        return; // first run: no manifest is normal, not a warning

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        copyBad(path);
        warnOnce(QStringLiteral("manifest-corrupt"),
                 QStringLiteral("The profile manifest %1 could not be parsed; the shell starts "
                                "with the files it finds and rewrites the manifest on the next "
                                "save.")
                     .arg(shortPath(path)));
        return;
    }

    const QJsonObject root = document.object();
    m_storeFormat = root.value(QStringLiteral("store_format")).toInt(kStoreFormat);
    m_manifestEngine = root.value(QStringLiteral("engine")).toString();
    const QString origin = root.value(QStringLiteral("origin")).toString();
    if (origin == QLatin1String("migrated") || origin == QLatin1String("adopted"))
        m_origin = origin;
    m_records = root.value(QStringLiteral("files")).toObject();

    if (m_storeFormat > kStoreFormat) {
        m_readOnly = true;
        warnOnce(QStringLiteral("store-newer"),
                 QStringLiteral("This profile store was written by a newer shell (format %1); "
                                "it is opened read-only so the newer files are not overwritten.")
                     .arg(m_storeFormat));
    }
}

void ProfileStore::loadActive()
{
    const QString path = QDir(m_root).filePath(QString::fromLatin1(kActiveFile));
    bool ok = false;
    const QByteArray bytes = readAll(path, &ok);
    if (ok) {
        QJsonParseError parseError{};
        const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
        if (parseError.error == QJsonParseError::NoError && document.isObject()) {
            const QJsonObject root = document.object();
            const QString profile = sanitizeName(root.value(QStringLiteral("profile")).toString());
            const QString collection =
                sanitizeName(root.value(QStringLiteral("collection")).toString());
            if (!profile.isEmpty())
                m_profileName = profile;
            if (!collection.isEmpty())
                m_collectionName = collection;
        } else {
            copyBad(path);
            warnOnce(QStringLiteral("active-corrupt"),
                     QStringLiteral("active.json could not be parsed; using Default/Default. "
                                    "The bad file is kept as %1.")
                         .arg(shortPath(path + QStringLiteral(".bad"))));
        }
    }

    // A named file that is gone, while another profile/collection exists: use
    // the first sorted name (same deterministic order as Library::list).
    const QString profilePath = settingsPath();
    if (!QFileInfo::exists(profilePath)) {
        const QStringList names = listNames(m_profilesDir);
        if (!names.isEmpty() && !names.contains(m_profileName)) {
            const QString chosen = names.constFirst();
            qInfo().noquote() << "[profile] active profile" << m_profileName
                              << "is missing; using" << chosen;
            m_profileName = chosen;
        }
    }
    const QString collectionPath = this->collectionPath();
    if (!QFileInfo::exists(collectionPath)) {
        const QStringList names = listNames(m_collectionsDir);
        if (!names.isEmpty() && !names.contains(m_collectionName)) {
            const QString chosen = names.constFirst();
            qInfo().noquote() << "[profile] active collection" << m_collectionName
                              << "is missing; using" << chosen;
            m_collectionName = chosen;
        }
    }
}

void ProfileStore::loadSettings()
{
    const QString path = settingsPath();
    bool fileExisted = false;
    loadDocument(QStringLiteral("profile"), path, true, &m_settingsCurrent,
                 &m_settingsBaseline, &m_settingsFileLoaded, &m_settingsForeign,
                 &m_settingsFromBackup, &fileExisted);
    m_settingsCorruptAtLoad = fileExisted && (m_settingsFromBackup || !m_settingsFileLoaded);
    if (!fileExisted) {
        m_settingsCurrent = QByteArrayLiteral("{}");
        m_settingsBaseline = canonical(m_settingsCurrent);
        m_settingsFileLoaded = false;
        m_settingsForeign = false;
        return;
    }
    qInfo().noquote() << "[profile] settings" << nativePath(path)
                      << (m_settingsFileLoaded ? QStringLiteral("loaded")
                                               : QStringLiteral("unusable, defaults"))
                      << m_settingsCurrent.size() << "bytes"
                      << (m_settingsFromBackup ? QStringLiteral("(from .bak)") : QString());
}

void ProfileStore::loadCollection()
{
    const QString path = collectionPath();
    bool fileExisted = false;
    loadDocument(QStringLiteral("collection"), path, false, &m_collectionCurrent,
                 &m_collectionBaseline, nullptr, &m_collectionForeign, nullptr,
                 &fileExisted);
    m_collectionCorruptAtLoad = fileExisted && m_collectionCurrent.isEmpty();
    if (!fileExisted) {
        m_collectionCurrent.clear();
        m_collectionBaseline.clear();
        m_collectionForeign = false;
        return;
    }
    qInfo().noquote() << "[profile] collection" << nativePath(path)
                      << (m_collectionCurrent.isEmpty() ? QStringLiteral("unusable, engine default")
                                                        : QStringLiteral("loaded"))
                      << m_collectionCurrent.size() << "bytes";
}

void ProfileStore::loadDocument(const QString &kind, const QString &path, bool tryBackup,
                                QByteArray *current, QByteArray *baseline, bool *loaded,
                                bool *foreign, bool *recoveredFromBackup, bool *fileExisted)
{
    const bool settings = kind == QLatin1String("profile");
    bool exists = false;
    const QByteArray bytes = readAll(path, &exists);
    if (fileExisted != nullptr)
        *fileExisted = exists;
    if (!exists) {
        if (loaded != nullptr)
            *loaded = false;
        return;
    }

    QJsonParseError parseError{};
    QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error == QJsonParseError::NoError && document.isObject()) {
        *current = bytes;
        *baseline = canonical(bytes);
        if (loaded != nullptr)
            *loaded = true;
        if (foreign != nullptr)
            *foreign = isForeignDocument(bytes, settings);
        return;
    }

    // Corrupt main file: keep its exact bytes, then try the backup (settings
    // only, matching Settings::load_or_default), else fall back to defaults.
    copyBad(path);
    const QString badPath = path + QStringLiteral(".bad");
    if (tryBackup) {
        bool backupExists = false;
        const QByteArray backup = readAll(path + QStringLiteral(".bak"), &backupExists);
        if (backupExists) {
            QJsonParseError backupError{};
            const QJsonDocument backupDocument = QJsonDocument::fromJson(backup, &backupError);
            if (backupError.error == QJsonParseError::NoError && backupDocument.isObject()) {
                *current = backup;
                *baseline = canonical(backup);
                if (loaded != nullptr)
                    *loaded = true;
                if (recoveredFromBackup != nullptr)
                    *recoveredFromBackup = true;
                if (foreign != nullptr)
                    *foreign = isForeignDocument(backup, settings);
                warnOnce(QStringLiteral("document-corrupt-") + kind,
                         QStringLiteral("%1 could not be parsed; the previous version was "
                                        "recovered from the .bak file. The bad bytes are kept "
                                        "as %2.")
                             .arg(shortPath(path), shortPath(badPath)));
                return;
            }
        }
    }

    *current = settings ? QByteArrayLiteral("{}") : QByteArray();
    *baseline = canonical(*current);
    if (loaded != nullptr)
        *loaded = false;
    if (foreign != nullptr)
        *foreign = false;
    warnOnce(QStringLiteral("document-corrupt-") + kind,
             settings
                 ? QStringLiteral("%1 could not be parsed; starting with the engine defaults. "
                                  "The bad file is kept as %2.")
                       .arg(shortPath(path), shortPath(badPath))
                 : QStringLiteral("%1 could not be parsed; starting with the default scene "
                                  "collection. The bad file is kept as %2.")
                       .arg(shortPath(path), shortPath(badPath)));
}

void ProfileStore::setEngineVersion(const QString &version)
{
    m_engineVersion = version.trimmed();
}

void ProfileStore::beginStartupApply()
{
    m_startupApply = true;
}

void ProfileStore::endStartupApply()
{
    m_startupApply = false;
}

void ProfileStore::rebaseSettings(const QString &engineJson)
{
    const QByteArray bytes = engineJson.toUtf8();
    if (canonical(bytes).isEmpty())
        return;
    m_settingsCurrent = bytes;
    m_settingsBaseline = canonical(bytes);
    m_settingsFileLoaded = true;
    m_settingsPending = false;
    m_pendingSettings.clear();
    m_settingsTimer.stop();
}

void ProfileStore::rebaseCollection(const QString &engineJson)
{
    const QByteArray bytes = engineJson.toUtf8();
    if (bytes.trimmed().isEmpty())
        return;
    m_collectionCurrent = bytes;
    m_collectionBaseline = canonical(bytes);
    m_collectionPending = false;
    m_pendingCollection.clear();
    m_collectionTimer.stop();
}

void ProfileStore::noteSettingsApplied(const QString &engineJson)
{
    const QByteArray bytes = engineJson.toUtf8();
    if (bytes.trimmed().isEmpty())
        return; // a busy read; the next apply or exit flush sees the document
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        warnOnce(QStringLiteral("settings-engine-invalid"),
                 QStringLiteral("The engine returned an invalid settings document; the profile "
                                "was not saved."));
        return;
    }

    m_settingsCurrent = bytes;
    m_settingsFileLoaded = true;
    if (m_startupApply || m_adopting) {
        // Startup and migration establishes the baseline only; the first real
        // change after that writes.
        m_settingsBaseline = canonical(bytes);
        return;
    }
    if (m_readOnly)
        return; // the second-instance warning was already raised at open
    if (canonical(bytes) == m_settingsBaseline && !m_settingsPending) {
        m_settingsTimer.stop();
        return;
    }
    m_pendingSettings = bytes;
    m_settingsPending = true;
    m_settingsTimer.start();
}

void ProfileStore::noteCollectionChanged(const QString &engineJson)
{
    const QByteArray bytes = engineJson.toUtf8();
    if (bytes.trimmed().isEmpty())
        return;
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        warnOnce(QStringLiteral("collection-engine-invalid"),
                 QStringLiteral("The engine returned an invalid scene collection; the profile "
                                "was not saved."));
        return;
    }

    m_collectionCurrent = bytes;
    if (m_startupApply || m_adopting) {
        m_collectionBaseline = canonical(bytes);
        return;
    }
    if (m_readOnly)
        return; // the second-instance warning was already raised at open
    if (canonical(bytes) == m_collectionBaseline && !m_collectionPending) {
        m_collectionTimer.stop();
        return;
    }
    m_pendingCollection = bytes;
    m_collectionPending = true;
    m_collectionTimer.start();
}

void ProfileStore::beginAdoption()
{
    m_adopting = true;
    m_settingsTimer.stop();
    m_collectionTimer.stop();
    m_settingsPending = false;
    m_collectionPending = false;
    m_pendingSettings.clear();
    m_pendingCollection.clear();
}

void ProfileStore::cancelAdoption()
{
    m_adopting = false;
}

bool ProfileStore::adopt(const QString &profile, const QString &collection,
                         const QString &settingsJson, const QString &collectionJson)
{
    if (m_readOnly)
        return false;

    m_adopting = false;
    const QString profileName = sanitizeName(profile);
    const QString collectionName = sanitizeName(collection);

    if (!settingsJson.trimmed().isEmpty()) {
        const QByteArray bytes = settingsJson.toUtf8();
        QJsonParseError parseError{};
        const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
        if (parseError.error != QJsonParseError::NoError || !document.isObject())
            return false;
        const QString path = QDir(m_profilesDir).filePath(profileName + QStringLiteral(".json"));
        if (!writeAtomic(path, bytes, true))
            return false;
        m_profileName = profileName;
        m_settingsCurrent = bytes;
        m_settingsBaseline = canonical(bytes);
        m_settingsFileLoaded = true;
        m_settingsForeign = false;
        m_settingsFromBackup = false;
        m_settingsCorruptAtLoad = false;
        recordWritten(relative(path), bytes, QStringLiteral("imported"));
    }

    if (!collectionJson.trimmed().isEmpty()) {
        const QByteArray bytes = collectionJson.toUtf8();
        QJsonParseError parseError{};
        const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
        if (parseError.error != QJsonParseError::NoError || !document.isObject())
            return false;
        const QString path =
            QDir(m_collectionsDir).filePath(collectionName + QStringLiteral(".json"));
        if (!writeAtomic(path, bytes, true))
            return false;
        m_collectionName = collectionName;
        m_collectionCurrent = bytes;
        m_collectionBaseline = canonical(bytes);
        m_collectionForeign = false;
        m_collectionCorruptAtLoad = false;
        recordWritten(relative(path), bytes, QStringLiteral("imported"));
    }

    if (!writeActive())
        return false;

    m_origin = QStringLiteral("migrated");
    if (!m_engineVersion.isEmpty())
        m_manifestEngine = m_engineVersion;
    // Manifest last: a partial adopt leaves no complete record, so the next
    // open treats the import as unfinished and the wizard can retry.
    writeManifest();
    qInfo().noquote() << "[profile] adopted" << m_profileName << "/" << m_collectionName
                      << "| settings:" << (settingsJson.isEmpty() ? "kept" : "written")
                      << "| collection:" << (collectionJson.isEmpty() ? "kept" : "written");
    return true;
}

bool ProfileStore::flush(QString *error)
{
    if (m_settingsTimer.isActive())
        m_settingsTimer.stop();
    if (m_collectionTimer.isActive())
        m_collectionTimer.stop();

    if (m_readOnly) {
        if (error != nullptr)
            *error = QStringLiteral("the profile store is read-only this session");
        return false;
    }

    bool ok = true;
    bool wrote = false;
    if (m_settingsPending) {
        QString reason;
        if (writeSettings(m_pendingSettings, &reason)) {
            m_settingsPending = false;
            m_pendingSettings.clear();
            wrote = true;
        } else {
            ok = false;
            if (error != nullptr)
                *error = reason;
        }
    }
    if (m_collectionPending) {
        QString reason;
        if (writeCollection(m_pendingCollection, &reason)) {
            m_collectionPending = false;
            m_pendingCollection.clear();
            wrote = true;
        } else {
            ok = false;
            if (error != nullptr && !reason.isEmpty())
                *error = reason;
        }
    }
    if (wrote) {
        const QString activePath = QDir(m_root).filePath(QString::fromLatin1(kActiveFile));
        if (!QFileInfo::exists(activePath))
            writeActive();
    }
    return ok;
}

bool ProfileStore::writeSettings(const QByteArray &bytes, QString *error)
{
    const QString path = targetPath(m_profilesDir, m_profileName, m_settingsForeign,
                                    m_settingsCorruptAtLoad,
                                    QString::fromLatin1(kProfilesDir));
    const QFileInfo info(path);

    // A fork changed the active name: persist it so the next start finds it.
    if (info.completeBaseName() != m_profileName) {
        qInfo().noquote() << "[profile] profile changed on disk; writing"
                          << nativePath(path) << "instead of overwriting"
                          << m_profileName << ".json";
        m_profileName = info.completeBaseName();
        m_settingsForeign = false;
        if (!writeActive()) {
            if (error != nullptr)
                *error = QStringLiteral("could not update active.json for the forked profile");
            return false;
        }
    }

    if (!m_versionCopied.contains(path))
        maybePreservePreVersion(path);

    const bool keepBackup = !m_settingsFromBackup && !m_settingsCorruptAtLoad;
    if (!writeAtomic(path, bytes, keepBackup)) {
        if (error != nullptr)
            *error = QStringLiteral("could not write %1").arg(nativePath(path));
        return false;
    }
    m_settingsFromBackup = false;
    m_settingsForeign = false;
    m_settingsCorruptAtLoad = false;
    m_settingsCurrent = bytes;
    m_settingsBaseline = canonical(bytes);
    m_settingsFileLoaded = true;
    recordWritten(relative(path), bytes, QStringLiteral("qt"));
    if (!m_engineVersion.isEmpty())
        m_manifestEngine = m_engineVersion;
    writeManifest();
    qInfo().noquote() << "[profile] saved settings" << nativePath(path)
                      << bytes.size() << "bytes";
    return true;
}

bool ProfileStore::writeCollection(const QByteArray &bytes, QString *error)
{
    const QString path = targetPath(m_collectionsDir, m_collectionName, m_collectionForeign,
                                    m_collectionCorruptAtLoad,
                                    QString::fromLatin1(kCollectionsDir));
    const QFileInfo info(path);
    if (info.completeBaseName() != m_collectionName) {
        qInfo().noquote() << "[profile] collection changed on disk; writing"
                          << nativePath(path) << "instead of overwriting"
                          << m_collectionName << ".json";
        m_collectionName = info.completeBaseName();
        m_collectionForeign = false;
        if (!writeActive()) {
            if (error != nullptr)
                *error = QStringLiteral("could not update active.json for the forked collection");
            return false;
        }
    }

    if (!m_versionCopied.contains(path))
        maybePreservePreVersion(path);

    if (!writeAtomic(path, bytes, !m_collectionCorruptAtLoad)) {
        if (error != nullptr)
            *error = QStringLiteral("could not write %1").arg(nativePath(path));
        return false;
    }
    m_collectionForeign = false;
    m_collectionCorruptAtLoad = false;
    m_collectionCurrent = bytes;
    m_collectionBaseline = canonical(bytes);
    recordWritten(relative(path), bytes, QStringLiteral("qt"));
    if (!m_engineVersion.isEmpty())
        m_manifestEngine = m_engineVersion;
    writeManifest();
    qInfo().noquote() << "[profile] saved collection" << nativePath(path)
                      << bytes.size() << "bytes";
    return true;
}

QString ProfileStore::targetPath(const QString &dir, const QString &name, bool foreign,
                                 bool corruptAtLoad, const QString &relativeDir)
{
    const QString path = QDir(dir).filePath(name + QStringLiteral(".json"));
    if (!QFileInfo::exists(path))
        return path;

    // The file was already unusable when it was loaded: its exact bytes are in
    // .bad, so repairing this one path is safe (and the acceptance test asks
    // for a valid Default.json again). A *valid* different file is still never
    // overwritten.
    if (corruptAtLoad)
        return path;

    const QString rel = relativeDir + QLatin1Char('/') + name + QStringLiteral(".json");
    const QJsonObject record = m_records.value(rel).toObject();
    const QByteArray onDisk = readAll(path);
    const bool known = record.contains(QStringLiteral("sha256"));
    const bool unchanged =
        known
        && record.value(QStringLiteral("sha256")).toString()
               == QString::fromLatin1(sha256(onDisk).toHex());
    if (known && unchanged && !foreign)
        return path;

    // A file this store did not write last, or a document from a newer schema:
    // never replace it. The new state goes to a unique sibling.
    const QString forked = QDir(dir).filePath(forkName(dir, name) + QStringLiteral(".json"));
    warnOnce(QStringLiteral("fork-") + relativeDir + QLatin1Char('-') + name,
             foreign
                 ? QStringLiteral("%1 comes from a newer build or another tool; this shell's "
                                  "changes are written to %2 so the original is untouched.")
                       .arg(shortPath(path), shortPath(forked))
                 : QStringLiteral("%1 changed on disk since this shell wrote it; this shell's "
                                  "changes are written to %2 so the other copy is untouched.")
                       .arg(shortPath(path), shortPath(forked)));
    return forked;
}

QString ProfileStore::forkName(const QString &dir, const QString &name)
{
    const QString base = name + QStringLiteral(" (Qt)");
    QString candidate = base;
    int index = 2;
    while (QFileInfo::exists(QDir(dir).filePath(candidate + QStringLiteral(".json")))) {
        candidate = base + QLatin1Char(' ') + QString::number(index);
        ++index;
    }
    return candidate;
}

void ProfileStore::maybePreservePreVersion(const QString &path)
{
    if (m_versionCopied.contains(path))
        return;
    if (m_manifestEngine.isEmpty() || m_engineVersion.isEmpty()
        || m_manifestEngine == m_engineVersion || !QFileInfo::exists(path)) {
        if (m_manifestEngine.isEmpty() || m_manifestEngine == m_engineVersion)
            m_versionCopied.insert(path);
        return;
    }

    QString old = m_manifestEngine;
    old.replace(QRegularExpression(QStringLiteral("[^A-Za-z0-9._-]+")),
                QStringLiteral("-"));
    if (old.size() > 80)
        old = old.left(80);
    const QString preserved = path + QStringLiteral(".pre-") + old;
    QFile::remove(preserved);
    if (QFile::copy(path, preserved)) {
        m_versionCopied.insert(path);
        warnOnce(QStringLiteral("pre-version-copy-") + path,
                 QStringLiteral("%1 was last written by %2; its exact bytes are kept as %3 "
                                "before this build replaces it.")
                     .arg(shortPath(path), m_manifestEngine, shortPath(preserved)));
    }
}

bool ProfileStore::writeActive()
{
    QJsonObject root;
    root.insert(QStringLiteral("profile"), m_profileName);
    root.insert(QStringLiteral("collection"), m_collectionName);
    const QByteArray bytes = QJsonDocument(root).toJson(QJsonDocument::Indented);
    const QString path = QDir(m_root).filePath(QString::fromLatin1(kActiveFile));
    if (!writeAtomic(path, bytes, false)) {
        warnOnce(QStringLiteral("active-write"),
                 QStringLiteral("active.json could not be written (%1).").arg(nativePath(path)));
        return false;
    }
    return true;
}

void ProfileStore::writeManifest()
{
    if (m_readOnly)
        return;

    QJsonObject root;
    root.insert(QStringLiteral("store_format"), kStoreFormat);
    root.insert(QStringLiteral("app"), m_appVersion);
    root.insert(QStringLiteral("engine"), m_manifestEngine);
    root.insert(QStringLiteral("origin"), m_origin);
    root.insert(QStringLiteral("files"), m_records);
    const QByteArray bytes = QJsonDocument(root).toJson(QJsonDocument::Indented);
    if (!writeAtomic(manifestPath(), bytes, false)) {
        warnOnce(QStringLiteral("manifest-write"),
                 QStringLiteral("The profile manifest %1 could not be written; the settings "
                                "and scenes themselves were saved.")
                     .arg(nativePath(manifestPath())));
    }
}

bool ProfileStore::writeAtomic(const QString &path, const QByteArray &bytes, bool keepBackup)
{
    if (m_readOnly)
        return false;

    const QFileInfo info(path);
    if (!QDir().mkpath(info.absolutePath()))
        return false;

    if (keepBackup && info.isFile()) {
        const QString backup = path + QStringLiteral(".bak");
        QFile::remove(backup);
        QFile::copy(path, backup);
    }

    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly))
        return false;
    if (file.write(bytes) != bytes.size()) {
        file.cancelWriting();
        return false;
    }
    // QSaveFile writes a sibling temp file and replaces the target on commit, so
    // a crash leaves either the previous complete file or the new complete one.
    return file.commit();
}

bool ProfileStore::copyBad(const QString &path)
{
    const QString bad = path + QStringLiteral(".bad");
    if (!QFileInfo::exists(path))
        return false;
    QFile::remove(bad);
    return QFile::copy(path, bad);
}

bool ProfileStore::recordWritten(const QString &relativePath, const QByteArray &bytes,
                                 const QString &writer)
{
    QJsonObject record;
    record.insert(QStringLiteral("sha256"),
                  QString::fromLatin1(sha256(bytes).toHex()));
    record.insert(QStringLiteral("bytes"), bytes.size());
    record.insert(QStringLiteral("writer"), writer);
    m_records.insert(relativePath, record);
    return true;
}

QString ProfileStore::settingsDocument() const
{
    return QString::fromUtf8(m_settingsCurrent);
}

QString ProfileStore::collectionDocument() const
{
    return QString::fromUtf8(m_collectionCurrent);
}

QString ProfileStore::settingsPath() const
{
    return QDir(m_profilesDir).filePath(m_profileName + QStringLiteral(".json"));
}

QString ProfileStore::collectionPath() const
{
    return QDir(m_collectionsDir).filePath(m_collectionName + QStringLiteral(".json"));
}

QString ProfileStore::manifestPath() const
{
    return QDir(m_root).filePath(QString::fromLatin1(kManifestFile));
}

QString ProfileStore::storeFormatText() const
{
    return QString::number(m_storeFormat);
}

void ProfileStore::warnOnce(const QString &key, const QString &text)
{
    if (m_warned.contains(key))
        return;
    m_warned.insert(key);
    m_lastWarning = text;
    qWarning().noquote() << "[profile]" << text;
    emit warningRaised(text);
}

QString ProfileStore::relative(const QString &path) const
{
    return QDir(m_root).relativeFilePath(path);
}

QString ProfileStore::sanitizeName(const QString &name) const
{
    // Same rule as ferrous-core library::sanitize: only the characters Windows
    // forbids in a file name are replaced. Fork names such as "Default (Qt)"
    // therefore survive a reload and stay the active profile.
    static const QString invalid = QStringLiteral("<>:\"/\\|?*");
    QString out;
    for (const QChar c : name.trimmed()) {
        if (invalid.contains(c) || c.isNull() || c.category() == QChar::Other_Control)
            out += QLatin1Char('_');
        else
            out += c;
    }
    while (out.endsWith(QLatin1Char('.')) || out.endsWith(QLatin1Char(' ')))
        out.chop(1);
    if (out.isEmpty())
        return QStringLiteral("Default");
    return out;
}

QStringList ProfileStore::listNames(const QString &dir) const
{
    QStringList names;
    const QFileInfoList entries =
        QDir(dir).entryInfoList(QStringList { QStringLiteral("*.json") }, QDir::Files, QDir::Name);
    for (const QFileInfo &entry : entries)
        names.append(entry.completeBaseName());
    return names;
}

QByteArray ProfileStore::canonical(const QByteArray &bytes)
{
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject())
        return QByteArray();
    return QJsonDocument(document.object()).toJson(QJsonDocument::Compact);
}

QByteArray ProfileStore::readAll(const QString &path, bool *ok)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly) || !file.isReadable()) {
        if (ok != nullptr)
            *ok = false;
        return {};
    }
    const QByteArray bytes = file.readAll();
    if (ok != nullptr)
        *ok = true;
    return bytes;
}

QByteArray ProfileStore::sha256(const QByteArray &bytes)
{
    return QCryptographicHash::hash(bytes, QCryptographicHash::Sha256);
}

bool ProfileStore::isForeignDocument(const QByteArray &bytes, bool settings)
{
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject())
        return false;
    const QJsonObject root = document.object();
    if (root.contains(QStringLiteral("schema")) || root.contains(QStringLiteral("version")))
        return true;
    if (settings) {
        // The only revision counter a settings document carries today.
        const QJsonObject ui = root.value(QStringLiteral("ui")).toObject();
        if (ui.value(QStringLiteral("layout_rev")).toInt(0) > kMaxLayoutRev)
            return true;
    }
    return false;
}
