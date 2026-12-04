#include "migratebridge.h"

#include "docklayoutcontroller.h"
#include "enginebridge.h"
#include "profilestore.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QRunnable>
#include <QSaveFile>
#include <QSettings>

#include <utility>

namespace {

constexpr int kMaxErrorMessage = 800;
constexpr int kSettingsWaitMs = 20000;
constexpr int kCollectionPollMs = 250;
constexpr int kCollectionWaitTicks = 40;

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString clipped(const QString &text)
{
    if (text.size() <= kMaxErrorMessage)
        return text;
    return text.left(kMaxErrorMessage) + QStringLiteral("...");
}

// Conversion failures can quote the value that failed to parse (serde names the
// value it rejected). That value may be a stream key, a password or a PIN, so
// every quoted span is removed before a message reaches the dialog or the log.
QString sanitizeMessage(const QString &text)
{
    QString out;
    out.reserve(text.size());
    bool inQuote = false;
    bool escaped = false;
    for (const QChar c : text) {
        if (inQuote) {
            if (escaped) {
                escaped = false;
            } else if (c == QLatin1Char('\\')) {
                escaped = true;
            } else if (c == QLatin1Char('"')) {
                out += QLatin1String("\"<redacted>\"");
                inQuote = false;
            }
            continue;
        }
        if (c == QLatin1Char('"')) {
            inQuote = true;
            continue;
        }
        out += c;
    }
    return out;
}

QStringList stringList(const QJsonArray &array)
{
    QStringList out;
    for (const QJsonValue &value : array)
        out << value.toString();
    return out;
}

QVariantMap objectMap(const QJsonObject &object)
{
    return object.toVariantMap();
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

MigrateBridge::MigrateBridge(EngineBridge *engine, DockLayoutController *layout,
                             QObject *parent)
    : QObject(parent)
    , m_engine(engine)
    , m_layoutController(layout)
{
    m_pool.setMaxThreadCount(1);
    m_pool.setExpiryTimeout(-1);

    m_applyTimeout.setSingleShot(true);
    m_applyTimeout.setInterval(kSettingsWaitMs);
    connect(&m_applyTimeout, &QTimer::timeout, this, [this]() {
        if (m_importState != QLatin1String("settings"))
            return;
        const QString status = m_engine ? m_engine->statusJson() : QString();
        const bool applied = status.contains(QStringLiteral("Settings apply: OK"))
            || status.contains(QStringLiteral("Settings apply: applied"));
        if (applied) {
            proceedToCollection();
            return;
        }
        failImport(QStringLiteral("No settings result from the engine (timed out)."));
    });

    m_collectionTimer.setInterval(kCollectionPollMs);
    connect(&m_collectionTimer, &QTimer::timeout, this, &MigrateBridge::pollCollection);

    if (m_engine)
        connect(m_engine, &EngineBridge::eventLogged, this,
                [this](const QString &kind, const QString &message, bool error) {
                    Q_UNUSED(error);
                    if (m_importState != QLatin1String("settings"))
                        return;
                    if (kind == QLatin1String("settings_applied")) {
                        m_applyTimeout.stop();
                        proceedToCollection();
                    } else if (kind == QLatin1String("settings_failed")) {
                        m_applyTimeout.stop();
                        failImport(message.isEmpty()
                                       ? QStringLiteral("The engine refused the settings.")
                                       : QStringLiteral("The engine refused the settings: %1")
                                             .arg(clipped(message)));
                    }
                });

    loadDone();
    loadLibrary();
}

MigrateBridge::~MigrateBridge()
{
    m_applyTimeout.stop();
    m_collectionTimer.stop();
    m_pool.clear();
    if (!m_pool.waitForDone(5000))
        qWarning() << "[migrate] worker did not finish before teardown";
}

bool MigrateBridge::available() const
{
    return m_abiOk && m_abiVersionFn && m_stringFreeFn && m_lastErrorFn && m_discoverFn
        && m_planFn && m_settingsFn && m_collectionFn && m_layoutFn;
}

void MigrateBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_MIGRATE_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_migrate_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_migrate_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_migrate_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_migrate_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_migrate_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[migrate] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_migrate_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-migrate-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[migrate] library not found; migration disabled";
        return;
    }

    m_abiVersionFn = resolveAs<quint32 (*)()>(m_library, "ferrous_migrate_abi_version");
    m_versionStringFn =
        resolveAs<const char *(*)()>(m_library, "ferrous_migrate_version_string");
    m_stringFreeFn = resolveAs<void (*)(char *)>(m_library, "ferrous_migrate_string_free");
    m_lastErrorFn = resolveAs<const char *(*)()>(m_library, "ferrous_migrate_last_error");
    m_discoverFn = resolveAs<qint32 (*)(char **)>(m_library, "ferrous_migrate_discover_json");
    m_planFn = resolveAs<qint32 (*)(const char *, const char *, char **)>(
        m_library, "ferrous_migrate_plan_json");
    m_settingsFn = resolveAs<qint32 (*)(const char *, char **)>(
        m_library, "ferrous_migrate_settings_json");
    m_collectionFn = resolveAs<qint32 (*)(const char *, char **)>(
        m_library, "ferrous_migrate_collection_json");
    m_layoutFn = resolveAs<qint32 (*)(const char *, char **)>(
        m_library, "ferrous_migrate_layout_json");

    if (!m_abiVersionFn || !m_stringFreeFn || !m_lastErrorFn) {
        m_detail = QStringLiteral("Migration DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[migrate]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersionFn();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_MIGRATE_ABI_VERSION) {
        m_detail = QStringLiteral("Migration ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_MIGRATE_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[migrate]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_discoverFn)
        missing << QStringLiteral("discover_json");
    if (!m_planFn)
        missing << QStringLiteral("plan_json");
    if (!m_settingsFn)
        missing << QStringLiteral("settings_json");
    if (!m_collectionFn)
        missing << QStringLiteral("collection_json");
    if (!m_layoutFn)
        missing << QStringLiteral("layout_json");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Migration DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[migrate]" << m_detail;
        return;
    }

    m_versionString = m_versionStringFn ? QString::fromUtf8(m_versionStringFn())
                                        : QStringLiteral("unknown");
    m_abiOk = true;
    qInfo().noquote() << "[migrate] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString;
}

QString MigrateBridge::takeError() const
{
    if (!m_lastErrorFn)
        return QString();
    const char *message = m_lastErrorFn();
    if (!message)
        return QString();
    return clipped(QString::fromUtf8(message));
}

QSettings *MigrateBridge::makeSettings() const
{
    if (!m_storagePath.isEmpty())
        return new QSettings(m_storagePath, QSettings::IniFormat);
    return new QSettings();
}

void MigrateBridge::setStoragePath(const QString &path)
{
    if (m_storagePath == path)
        return;
    m_storagePath = path;
    loadDone();
    emit stateChanged();
}

void MigrateBridge::setAutoPromptAllowed(bool allowed)
{
    if (m_autoPromptAllowed == allowed)
        return;
    m_autoPromptAllowed = allowed;
    emit stateChanged();
}

void MigrateBridge::setVerifyMode(bool verify)
{
    m_verifyMode = verify;
}

void MigrateBridge::loadDone()
{
    QSettings *settings = makeSettings();
    m_done = settings->value(QStringLiteral("migration/done"), false).toBool();
    m_doneReason = settings->value(QStringLiteral("migration/result")).toString();
    m_doneAt = settings->value(QStringLiteral("migration/when")).toString();
    delete settings;
}

bool MigrateBridge::reloadDone()
{
    const bool before = m_done;
    loadDone();
    emit doneChanged();
    qInfo().noquote() << "[migrate] reloaded done flag:"
                      << (m_done ? QStringLiteral("yes") : QStringLiteral("no"))
                      << "| reason:" << (m_doneReason.isEmpty() ? QStringLiteral("-") : m_doneReason)
                      << "| changed:" << (before != m_done);
    return m_done;
}

bool MigrateBridge::clearDone()
{
    if (!m_verifyMode)
        return false;
    QSettings *settings = makeSettings();
    settings->remove(QStringLiteral("migration"));
    settings->sync();
    delete settings;
    m_done = false;
    m_doneReason.clear();
    m_doneAt.clear();
    emit doneChanged();
    return true;
}

void MigrateBridge::markDone(const QString &reason)
{
    m_done = true;
    m_doneReason = reason;
    m_doneAt = QDateTime::currentDateTimeUtc().toString(Qt::ISODate);
    QSettings *settings = makeSettings();
    settings->setValue(QStringLiteral("migration/done"), true);
    settings->setValue(QStringLiteral("migration/result"), reason);
    settings->setValue(QStringLiteral("migration/planId"), m_planId);
    settings->setValue(QStringLiteral("migration/settingsFingerprint"), m_settingsFingerprint);
    settings->setValue(QStringLiteral("migration/collectionFingerprint"), m_collectionFingerprint);
    settings->setValue(QStringLiteral("migration/when"), m_doneAt);
    settings->sync();
    delete settings;
    qInfo().noquote() << "[migrate] marked" << reason << "| plan:" << m_planId
                      << "| store:" << (m_storagePath.isEmpty()
                                            ? QStringLiteral("shell QSettings")
                                            : shortPath(m_storagePath));
    emit doneChanged();
}

bool MigrateBridge::shouldAutoPrompt() const
{
    return m_autoPromptAllowed && !m_verifyMode && !m_done && m_found;
}

void MigrateBridge::refresh(bool autoPrompt)
{
    if (!available()) {
        m_discoverText = QStringLiteral("Migration bridge unavailable");
        m_planError = m_discoverText;
        emit discoveryChanged();
        emit planChanged();
        return;
    }
    if (m_busy)
        return;

    m_busy = true;
    m_pendingPrompt = autoPrompt;
    emit stateChanged();
    m_pool.start(new FunctionRunnable([this]() {
        char *discoverRaw = nullptr;
        const qint32 discoverCode = m_discoverFn(&discoverRaw);
        const QString discoverJson = discoverRaw ? QString::fromUtf8(discoverRaw) : QString();
        if (discoverRaw)
            m_stringFreeFn(discoverRaw);
        QString discoverError = discoverCode == FERROUS_MIGRATE_OK ? QString() : takeError();

        char *planRaw = nullptr;
        // Null/empty paths mean "the active profile/collection" exactly as the
        // egui shell resolves them (FERROUS_CONFIG_DIR honoured).
        const qint32 planCode = m_planFn(nullptr, nullptr, &planRaw);
        const QString planJson = planRaw ? QString::fromUtf8(planRaw) : QString();
        if (planRaw)
            m_stringFreeFn(planRaw);
        const QString planError = planCode == FERROUS_MIGRATE_OK ? QString() : takeError();

        // The consent plan's `layout` block is only a summary. The tree the
        // shell applies comes from `ferrous_migrate_layout_json`, the crate's
        // neutral `ferrous.layout.plan/1` document. It carries dock ids,
        // shares, floating rects and the Simple flag - no secrets.
        char *layoutRaw = nullptr;
        const qint32 layoutCode = m_layoutFn(nullptr, &layoutRaw);
        const QString layoutPlanJson =
            layoutRaw ? QString::fromUtf8(layoutRaw) : QString();
        if (layoutRaw)
            m_stringFreeFn(layoutRaw);
        const QString layoutError = layoutCode == FERROUS_MIGRATE_OK ? QString() : takeError();

        QMetaObject::invokeMethod(
            this,
            [this, discoverCode, planCode, discoverJson, planJson, layoutPlanJson,
             discoverError, planError, layoutError]() {
                m_busy = false;
                emit stateChanged();
                QString error = discoverError;
                if (planCode != FERROUS_MIGRATE_OK && error.isEmpty())
                    error = planError;
                if (!layoutError.isEmpty())
                    qInfo().noquote() << "[migrate] layout plan unavailable:" << layoutError;
                handleDiscovery(discoverCode, planCode, discoverJson, planJson,
                                layoutPlanJson, error);
            },
            Qt::QueuedConnection);
    }));
}

bool MigrateBridge::startAutoPrompt()
{
    if (!m_autoPromptAllowed)
        return false;
    if (m_done) {
        qInfo().noquote() << "[migrate] first-run check skipped: migration already answered ("
                          << m_doneReason << ")";
        return false;
    }
    // A store that already records "migrated" means the previous run finished
    // adopt() but died before the QSettings done flag. Record it now instead of
    // importing a second time.
    if (m_engine && m_engine->profileStore()
        && m_engine->profileStore()->origin() == QLatin1String("migrated")) {
        qInfo().noquote()
            << "[migrate] the profile store is already migrated; recording the done flag "
               "without re-importing";
        markDone(QStringLiteral("adopted"));
        return false;
    }
    refresh(true);
    return true;
}

void MigrateBridge::handleDiscovery(qint32 discoverCode, qint32 planCode,
                                    const QString &discoverJson, const QString &planJson,
                                    const QString &layoutPlanJson, const QString &error)
{
    resetPlan();

    if (discoverCode != FERROUS_MIGRATE_OK) {
        m_discoverText = error.isEmpty() ? QStringLiteral("migration discovery failed") : error;
        m_planError = m_discoverText;
        qWarning().noquote() << "[migrate] discovery failed:" << m_discoverText;
        emit discoveryChanged();
        emit planChanged();
        emit choiceChanged();
        return;
    }

    m_discoveryJson = discoverJson;
    const QJsonDocument discoverDocument = QJsonDocument::fromJson(discoverJson.toUtf8());
    if (!discoverDocument.isObject()) {
        m_discoverText = QStringLiteral("migration discovery returned an invalid document");
        m_planError = m_discoverText;
        emit discoveryChanged();
        emit planChanged();
        emit choiceChanged();
        return;
    }
    applyDiscovery(discoverDocument.object());

    if (planCode != FERROUS_MIGRATE_OK) {
        m_planError = error.isEmpty() ? QStringLiteral("migration plan failed") : error;
        m_discoverText = m_planError;
        qWarning().noquote() << "[migrate] plan failed:" << m_planError;
        emit discoveryChanged();
        emit planChanged();
        emit choiceChanged();
        return;
    }

    const QJsonDocument planDocument = QJsonDocument::fromJson(planJson.toUtf8());
    if (!planDocument.isObject()) {
        m_planError = QStringLiteral("migration plan returned an invalid document");
        emit planChanged();
        emit choiceChanged();
        return;
    }
    applyPlan(planDocument.object());
    m_fullLayoutPlanJson = layoutPlanJson;

    qInfo().noquote() << "[migrate] discovery:"
                      << (m_found ? QStringLiteral("legacy profile found") : QStringLiteral("none"))
                      << "| config:" << shortPath(m_configDir)
                      << "| profiles:" << m_profiles.size()
                      << "| collections:" << m_collections.size()
                      << "| plan:" << (m_canApply ? QStringLiteral("can apply")
                                                  : QStringLiteral("blocked"))
                      << "| scenes:" << m_counts.value(QStringLiteral("scenes")).toInt()
                      << "| sources:" << m_counts.value(QStringLiteral("sources")).toInt()
                      << "| drop:" << m_willDrop.size()
                      << "| skipped:" << m_skippedSources.size()
                      << "| warnings:" << m_warnings.size();

    emit discoveryChanged();
    emit planChanged();
    emit choiceChanged();

    if (m_pendingPrompt) {
        m_pendingPrompt = false;
        if (shouldAutoPrompt() && !m_promptOffered) {
            m_promptOffered = true;
            qInfo().noquote() << "[migrate] first-run migration prompt queued";
            emit promptWanted();
        }
    }
}

void MigrateBridge::applyDiscovery(const QJsonObject &root)
{
    m_configDir = root.value(QStringLiteral("config_dir")).toString();
    m_configDirExists = root.value(QStringLiteral("config_dir_exists")).toBool();
    m_envOverride = root.value(QStringLiteral("env_override")).toBool();

    const QJsonObject active = root.value(QStringLiteral("active")).toObject();
    m_activeProfile = active.value(QStringLiteral("profile")).toString();
    m_activeCollection = active.value(QStringLiteral("collection")).toString();

    m_notes = stringList(root.value(QStringLiteral("notes")).toArray());

    bool found = false;
    const auto rowsFor = [&found](const QJsonArray &array, const QString &role) {
        QVariantList rows;
        for (const QJsonValue &value : array) {
            const QJsonObject entry = value.toObject();
            const QString parse = entry.value(QStringLiteral("parse")).toString();
            if (parse == QLatin1String("ok"))
                found = true;
            QVariantMap row{
                {QStringLiteral("name"), entry.value(QStringLiteral("name")).toString()},
                {QStringLiteral("path"), entry.value(QStringLiteral("path")).toString()},
                {QStringLiteral("role"),
                 entry.value(QStringLiteral("role")).toString(role)},
                {QStringLiteral("active"), entry.value(QStringLiteral("active")).toBool()},
                {QStringLiteral("parse"), parse},
                {QStringLiteral("detail"), entry.value(QStringLiteral("detail")).toString()},
                {QStringLiteral("size"), entry.value(QStringLiteral("size")).toVariant()},
                {QStringLiteral("modified"), entry.value(QStringLiteral("modified")).toString()},
                {QStringLiteral("layout"), entry.value(QStringLiteral("layout")).toString()},
                {QStringLiteral("hasBackup"),
                 entry.value(QStringLiteral("has_backup")).toBool()},
            };
            rows.append(row);
        }
        return rows;
    };

    m_profiles = rowsFor(root.value(QStringLiteral("settings")).toArray(),
                         QStringLiteral("profile"));
    m_collections = rowsFor(root.value(QStringLiteral("collections")).toArray(),
                            QStringLiteral("collection"));
    m_found = found;

    if (!m_found) {
        m_discoverText = m_configDirExists
            ? QStringLiteral("No classic Ferrous Studio profile was found in %1.")
                  .arg(shortPath(m_configDir))
            : QStringLiteral("No classic Ferrous Studio profile folder exists at %1.")
                  .arg(shortPath(m_configDir));
    } else {
        m_discoverText = QStringLiteral("Classic profile: %1  ·  %2 settings file(s), "
                                        "%3 collection(s)")
                             .arg(shortPath(m_configDir))
                             .arg(m_profiles.size())
                             .arg(m_collections.size());
    }
}

void MigrateBridge::resetPlan()
{
    m_discoveryJson.clear();
    m_planJson.clear();
    m_canApply = false;
    m_nothingToMigrate = true;
    m_planId.clear();
    m_settingsFingerprint.clear();
    m_collectionFingerprint.clear();
    m_counts.clear();
    m_willDrop.clear();
    m_invalidFields.clear();
    m_adjustedFields.clear();
    m_convertedFields.clear();
    m_skippedSources.clear();
    m_secrets.clear();
    m_blocking.clear();
    m_warnings.clear();
    m_layout.clear();
    m_fullLayoutPlanJson.clear();
    resetLayoutApply();
    m_settingsState = QStringLiteral("missing");
    m_collectionState = QStringLiteral("missing");
    m_settingsPath.clear();
    m_collectionPath.clear();
    m_planError.clear();
    m_overwriteRequired = false;
    m_overwriteConfirmed = false;
}

void MigrateBridge::applyPlan(const QJsonObject &root)
{
    m_planJson = QString::fromUtf8(QJsonDocument(root).toJson(QJsonDocument::Compact));
    m_canApply = root.value(QStringLiteral("can_apply")).toBool();
    m_nothingToMigrate = root.value(QStringLiteral("nothing_to_migrate")).toBool(true);
    m_planId = root.value(QStringLiteral("plan_id")).toString();
    m_counts = objectMap(root.value(QStringLiteral("counts")).toObject());
    m_warnings = stringList(root.value(QStringLiteral("warnings")).toArray());

    const QJsonObject settings = root.value(QStringLiteral("settings")).toObject();
    m_settingsState = settings.value(QStringLiteral("state")).toString(QStringLiteral("missing"));
    m_settingsPath = settings.value(QStringLiteral("path")).toString();
    m_settingsFingerprint = settings.value(QStringLiteral("fingerprint")).toString();
    m_willDrop.clear();
    const auto appendDrops = [this](const QJsonArray &array, const QString &file) {
        for (const QJsonValue &value : array) {
            m_willDrop.append(QVariantMap{
                {QStringLiteral("file"), file},
                {QStringLiteral("path"), value.toString()},
            });
        }
    };
    const auto appendPaths = [](const QJsonArray &array, const QString &file,
                                QVariantList *out) {
        for (const QJsonValue &value : array) {
            out->append(QVariantMap{
                {QStringLiteral("file"), file},
                {QStringLiteral("path"), value.toString()},
            });
        }
    };
    appendDrops(settings.value(QStringLiteral("will_drop")).toArray(),
                QStringLiteral("settings"));
    appendPaths(settings.value(QStringLiteral("invalid")).toArray(), QStringLiteral("settings"),
                &m_invalidFields);
    appendPaths(settings.value(QStringLiteral("adjusted")).toArray(), QStringLiteral("settings"),
                &m_adjustedFields);
    for (const QJsonValue &value : settings.value(QStringLiteral("converted")).toArray()) {
        const QJsonObject entry = value.toObject();
        m_convertedFields.append(QVariantMap{
            {QStringLiteral("file"), QStringLiteral("settings")},
            {QStringLiteral("path"), entry.value(QStringLiteral("path")).toString()},
            {QStringLiteral("note"), entry.value(QStringLiteral("note")).toString()},
        });
    }

    const QJsonObject collection = root.value(QStringLiteral("collection")).toObject();
    m_collectionState =
        collection.value(QStringLiteral("state")).toString(QStringLiteral("missing"));
    m_collectionPath = collection.value(QStringLiteral("path")).toString();
    m_collectionFingerprint = collection.value(QStringLiteral("fingerprint")).toString();
    appendDrops(collection.value(QStringLiteral("will_drop")).toArray(),
                QStringLiteral("collection"));
    appendPaths(collection.value(QStringLiteral("invalid")).toArray(),
                QStringLiteral("collection"), &m_invalidFields);
    appendPaths(collection.value(QStringLiteral("adjusted")).toArray(),
                QStringLiteral("collection"), &m_adjustedFields);
    for (const QJsonValue &value : collection.value(QStringLiteral("skipped_sources")).toArray()) {
        const QJsonObject entry = value.toObject();
        m_skippedSources.append(QVariantMap{
            {QStringLiteral("scene"), entry.value(QStringLiteral("scene")).toString()},
            {QStringLiteral("name"), entry.value(QStringLiteral("name")).toString()},
            {QStringLiteral("kind"), entry.value(QStringLiteral("kind")).toString()},
            {QStringLiteral("reason"), entry.value(QStringLiteral("reason")).toString()},
        });
    }

    for (const QJsonValue &value : root.value(QStringLiteral("secrets")).toArray()) {
        const QJsonObject entry = value.toObject();
        m_secrets.append(QVariantMap{
            {QStringLiteral("file"), entry.value(QStringLiteral("file")).toString()},
            {QStringLiteral("path"), entry.value(QStringLiteral("path")).toString()},
            {QStringLiteral("value"), entry.value(QStringLiteral("value")).toString()},
        });
    }

    for (const QJsonValue &value : root.value(QStringLiteral("blocking")).toArray()) {
        const QJsonObject entry = value.toObject();
        m_blocking.append(QVariantMap{
            {QStringLiteral("file"), entry.value(QStringLiteral("file")).toString()},
            {QStringLiteral("code"), entry.value(QStringLiteral("code")).toString()},
            {QStringLiteral("message"), entry.value(QStringLiteral("message")).toString()},
        });
    }

    const QJsonObject layout = root.value(QStringLiteral("layout")).toObject();
    if (!layout.isEmpty()) {
        QVariantList mapped;
        for (const QJsonValue &value : layout.value(QStringLiteral("docks_mapped")).toArray()) {
            const QJsonObject dock = value.toObject();
            mapped.append(QVariantMap{
                {QStringLiteral("id"), dock.value(QStringLiteral("id")).toString()},
                {QStringLiteral("title"), dock.value(QStringLiteral("title")).toString()},
                {QStringLiteral("state"), dock.value(QStringLiteral("state")).toString()},
                {QStringLiteral("group"), dock.value(QStringLiteral("group")).toString()},
            });
        }
        QVariantList defaultPlaced;
        for (const QJsonValue &value :
             layout.value(QStringLiteral("docks_default_place")).toArray()) {
            const QJsonObject dock = value.toObject();
            defaultPlaced.append(QVariantMap{
                {QStringLiteral("id"), dock.value(QStringLiteral("id")).toString()},
                {QStringLiteral("title"), dock.value(QStringLiteral("title")).toString()},
                {QStringLiteral("group"), dock.value(QStringLiteral("group")).toString()},
            });
        }
        m_layout = QVariantMap{
            {QStringLiteral("state"), layout.value(QStringLiteral("state")).toString()},
            {QStringLiteral("mapped"), mapped},
            {QStringLiteral("defaultPlaced"), defaultPlaced},
            {QStringLiteral("closed"), stringList(layout.value(QStringLiteral("docks_closed")).toArray())},
            {QStringLiteral("floatingWindows"), layout.value(QStringLiteral("floating_windows")).toInt()},
            {QStringLiteral("simpleMode"), layout.value(QStringLiteral("simple_mode")).toBool()},
            {QStringLiteral("savedLayouts"), layout.value(QStringLiteral("saved_layouts")).toInt()},
            {QStringLiteral("advanced"), layout.value(QStringLiteral("has_advanced_layout")).toBool()},
            {QStringLiteral("appliedMigrations"),
             stringList(layout.value(QStringLiteral("applied_migrations")).toArray())},
            {QStringLiteral("cannotCarryOver"),
             stringList(layout.value(QStringLiteral("cannot_carry_over")).toArray())},
            {QStringLiteral("warnings"),
             stringList(layout.value(QStringLiteral("warnings")).toArray())},
        };
    }

    // Both halves are offered only when their file actually parsed; a missing
    // file is not a checkbox to tick.
    m_wantSettings = m_settingsState == QLatin1String("ok");
    m_wantCollection = m_collectionState == QLatin1String("ok");

    m_overwriteRequired = engineScenesBeyondDefault();
    m_overwriteConfirmed = !m_overwriteRequired;
}

void MigrateBridge::setWantSettings(bool want)
{
    if (m_wantSettings == want)
        return;
    m_wantSettings = want;
    emit choiceChanged();
}

void MigrateBridge::setWantCollection(bool want)
{
    if (m_wantCollection == want)
        return;
    m_wantCollection = want;
    emit choiceChanged();
}

void MigrateBridge::setOverwriteConfirmed(bool confirmed)
{
    if (m_overwriteConfirmed == confirmed)
        return;
    m_overwriteConfirmed = confirmed;
    emit choiceChanged();
}

bool MigrateBridge::canImport() const
{
    if (!available() || !m_canApply || m_importState == QLatin1String("converting")
        || m_importState == QLatin1String("settings")
        || m_importState == QLatin1String("collection")) {
        return false;
    }
    if ((!m_wantSettings || m_settingsState != QLatin1String("ok"))
        && (!m_wantCollection || m_collectionState != QLatin1String("ok"))) {
        return false;
    }
    if (m_overwriteRequired && !m_overwriteConfirmed)
        return false;
    return m_engine != nullptr;
}

bool MigrateBridge::engineScenesBeyondDefault()
{
    if (!m_engine)
        return false;
    // The engine's default collection is one scene named "Scene" with one
    // Display Capture item (ferrous-core SceneCollection::default). Anything
    // else is the user's own content and must not be replaced silently.
    const QJsonDocument document =
        QJsonDocument::fromJson(m_engine->collectionJson().toUtf8());
    if (!document.isObject())
        return m_engine->sceneCount() > 0;
    const QJsonArray scenes = document.object().value(QStringLiteral("scenes")).toArray();
    if (scenes.size() > 1)
        return true;
    if (scenes.isEmpty())
        return false;
    const QJsonObject scene = scenes.first().toObject();
    if (scene.value(QStringLiteral("name")).toString() != QLatin1String("Scene"))
        return true;
    const QJsonArray items = scene.value(QStringLiteral("items")).toArray();
    if (items.size() != 1)
        return true;
    const QJsonObject source =
        items.first().toObject().value(QStringLiteral("source")).toObject();
    return source.value(QStringLiteral("kind")).toString()
        != QLatin1String("display_capture");
}

QStringList MigrateBridge::engineSceneNames() const
{
    QStringList names;
    if (!m_engine)
        return names;
    const QVariantList scenes = m_engine->scenes();
    for (const QVariant &entry : scenes)
        names << entry.toMap().value(QStringLiteral("name")).toString();
    return names;
}

void MigrateBridge::setImportState(const QString &state, const QString &text)
{
    m_importState = state;
    m_importText = text;
    emit importChanged();
    emit choiceChanged();
}

QString MigrateBridge::settingsJson(const QString &path) const
{
    if (!available())
        return QString();
    const QByteArray encoded = QDir::toNativeSeparators(path).toUtf8();
    char *raw = nullptr;
    const qint32 code = m_settingsFn(path.trimmed().isEmpty() ? nullptr : encoded.constData(),
                                     &raw);
    const QString json = raw ? QString::fromUtf8(raw) : QString();
    if (raw)
        m_stringFreeFn(raw);
    if (code != FERROUS_MIGRATE_OK)
        return QString();
    return json;
}

QString MigrateBridge::collectionJson(const QString &path) const
{
    if (!available())
        return QString();
    const QByteArray encoded = QDir::toNativeSeparators(path).toUtf8();
    char *raw = nullptr;
    const qint32 code = m_collectionFn(path.trimmed().isEmpty() ? nullptr : encoded.constData(),
                                       &raw);
    const QString json = raw ? QString::fromUtf8(raw) : QString();
    if (raw)
        m_stringFreeFn(raw);
    if (code != FERROUS_MIGRATE_OK)
        return QString();
    return json;
}

QString MigrateBridge::layoutPlan(const QString &path) const
{
    if (!available())
        return QString();
    const QByteArray encoded = QDir::toNativeSeparators(path).toUtf8();
    char *raw = nullptr;
    const qint32 code = m_layoutFn(path.trimmed().isEmpty() ? nullptr : encoded.constData(),
                                   &raw);
    const QString json = raw ? QString::fromUtf8(raw) : QString();
    if (raw)
        m_stringFreeFn(raw);
    if (code != FERROUS_MIGRATE_OK)
        return QString();
    return json;
}

void MigrateBridge::clearImportResult()
{
    if (m_importState == QLatin1String("converting")
        || m_importState == QLatin1String("settings")
        || m_importState == QLatin1String("collection")) {
        return;
    }
    m_importState = QStringLiteral("idle");
    m_importText.clear();
    m_pendingSettingsJson.clear();
    m_pendingCollectionJson.clear();
    m_expectedScenes.clear();
    m_applySettings = false;
    m_applyCollection = false;
    emit importChanged();
    emit choiceChanged();
}

bool MigrateBridge::prepareRerun()
{
    clearImportResult();
    m_overwriteConfirmed = !engineScenesBeyondDefault();
    m_overwriteRequired = engineScenesBeyondDefault();
    refresh(false);
    return true;
}

QStringList MigrateBridge::layoutLimits()
{
    // What a KDDW projection of an egui layout cannot reproduce. Both the
    // dialog and the README list exactly this text.
    return {
        QStringLiteral("tab order inside a group: KDDW 2.5.1 has no tab-reorder API, so the tabs "
                       "are added in the saved order and cannot be moved afterwards"),
        QStringLiteral("collapsed groups and side bars: KDDW has no collapsed/auto-hide "
                       "equivalent, so a group the classic app had collapsed opens expanded"),
        QStringLiteral("exact split shares: shares are applied as initial sizes and KDDW may "
                       "adjust them to each panel's minimum size"),
        QStringLiteral("Simple mode: the Qt shell has no Simple switch; the arrangement the flag "
                       "produced is what is applied"),
        QStringLiteral("focus, tab-strip scroll and cached rectangles: runtime state that neither "
                       "format stores"),
        QStringLiteral("floating rects saved in egui points are applied 1:1 (both are "
                       "device-independent) and clamped to a connected screen"),
        QStringLiteral("custom docks (custom-N) have no Qt equivalent; the Qt shell's Browser "
                       "panel is not substituted"),
        QStringLiteral("panels the classic layout did not know (VST3, Filters, Multiview, "
                       "Browser) stay closed after the apply"),
    };
}

void MigrateBridge::setLayoutApply(const QString &state, const QString &text)
{
    if (m_layoutApplyState == state && m_layoutApplyText == text)
        return;
    m_layoutApplyState = state;
    m_layoutApplyText = text;
    emit layoutApplyChanged();
}

void MigrateBridge::resetLayoutApply()
{
    m_layoutNotCarried.clear();
    m_layoutApplyReport.clear();
    setLayoutApply(QStringLiteral("idle"), QString());
}

bool MigrateBridge::applyLayoutPlan(const QString &planJson)
{
    if (!m_layoutController) {
        m_layoutApplyReport.clear();
        m_layoutNotCarried = layoutLimits();
        setLayoutApply(QStringLiteral("unavailable"),
                       QStringLiteral("Dock layout not applied: the layout controller is not "
                                      "available."));
        return false;
    }
    if (planJson.trimmed().isEmpty()) {
        m_layoutApplyReport.clear();
        m_layoutNotCarried = layoutLimits();
        setLayoutApply(QStringLiteral("unavailable"),
                       QStringLiteral("Dock layout not applied: the classic profile has no "
                                      "layout document the crate could convert."));
        return false;
    }

    const bool ok = m_layoutController->applyPlanJson(planJson);
    m_layoutApplyReport = m_layoutController->lastPlanReport();
    const QJsonObject report = QJsonDocument::fromJson(m_layoutApplyReport.toUtf8()).object();
    const QJsonObject counts = report.value(QStringLiteral("counts")).toObject();

    m_layoutNotCarried = layoutLimits();
    for (const QJsonValue &value : report.value(QStringLiteral("notCarried")).toArray()) {
        m_layoutNotCarried.prepend(
            QStringLiteral("custom dock '%1' from the classic layout").arg(value.toString()));
    }
    for (const QJsonValue &value : report.value(QStringLiteral("warnings")).toArray())
        m_layoutNotCarried.append(value.toString());

    if (ok) {
        setLayoutApply(
            QStringLiteral("applied"),
            QStringLiteral("Applied the classic dock layout: %1 panel(s) in %2 tab group(s), "
                           "%3 floating window(s), %4 panel(s) left closed. %5 item(s) could not "
                           "be carried (see below).")
                .arg(counts.value(QStringLiteral("placed")).toInt())
                .arg(counts.value(QStringLiteral("groups")).toInt())
                .arg(counts.value(QStringLiteral("floating")).toInt())
                .arg(counts.value(QStringLiteral("closed")).toInt())
                .arg(m_layoutNotCarried.size()));
        if (!m_verifyMode && m_layoutController->save()) {
            qInfo().noquote() << "[migrate] dock layout applied and saved";
        }
    } else {
        const QString reason = report.value(QStringLiteral("reason")).toString();
        const QString rollback = report.value(QStringLiteral("rollback")).toString();
        setLayoutApply(
            QStringLiteral("refused"),
            QStringLiteral("Dock layout not applied%1: %2")
                .arg(rollback.isEmpty() ? QString() : QStringLiteral(" (%1)").arg(rollback),
                     reason.isEmpty() ? QStringLiteral("the plan was refused") : reason));
    }
    qInfo().noquote() << "[migrate] dock layout apply:"
                      << (ok ? QStringLiteral("applied") : QStringLiteral("refused"))
                      << "| report bytes:" << m_layoutApplyReport.size()
                      << "| not carried:" << m_layoutNotCarried.size();
    return ok;
}

bool MigrateBridge::importNow()
{
    if (!canImport()) {
        if (!available()) {
            setImportState(QStringLiteral("failed"),
                           QStringLiteral("Migration bridge unavailable."));
        } else if (!m_canApply) {
            setImportState(QStringLiteral("failed"),
                           m_planError.isEmpty()
                               ? QStringLiteral("The plan cannot be applied; see the blockers.")
                               : m_planError);
        } else if ((!m_wantSettings || m_settingsState != QLatin1String("ok"))
                   && (!m_wantCollection || m_collectionState != QLatin1String("ok"))) {
            setImportState(QStringLiteral("failed"),
                           QStringLiteral("Tick at least one of settings or scenes."));
        } else if (m_overwriteRequired && !m_overwriteConfirmed) {
            setImportState(QStringLiteral("failed"),
                           QStringLiteral("Confirm replacing the scene collection first."));
        } else {
            setImportState(QStringLiteral("failed"),
                           QStringLiteral("The engine is not available."));
        }
        return false;
    }

    m_applySettings = m_wantSettings && m_settingsState == QLatin1String("ok");
    m_applyCollection = m_wantCollection && m_collectionState == QLatin1String("ok");
    m_pendingSettingsJson.clear();
    m_pendingCollectionJson.clear();
    m_expectedScenes.clear();

    const QByteArray settingsPath = m_settingsPath.toUtf8();
    const QByteArray collectionPath = m_collectionPath.toUtf8();
    const bool wantedSettings = m_applySettings;
    const bool wantedCollection = m_applyCollection;

    setImportState(QStringLiteral("converting"), QStringLiteral("Converting the classic profile…"));

    m_pool.start(new FunctionRunnable([this, settingsPath, collectionPath, wantedSettings,
                                       wantedCollection]() {
        qint32 settingsCode = FERROUS_MIGRATE_OK;
        QString settingsJson;
        if (wantedSettings) {
            char *raw = nullptr;
            settingsCode = m_settingsFn(settingsPath.constData(), &raw);
            settingsJson = raw ? QString::fromUtf8(raw) : QString();
            if (raw)
                m_stringFreeFn(raw);
        }
        const QString settingsError =
            settingsCode == FERROUS_MIGRATE_OK ? QString() : takeError();

        qint32 collectionCode = FERROUS_MIGRATE_OK;
        QString collectionJson;
        if (wantedCollection) {
            char *raw = nullptr;
            collectionCode = m_collectionFn(collectionPath.constData(), &raw);
            collectionJson = raw ? QString::fromUtf8(raw) : QString();
            if (raw)
                m_stringFreeFn(raw);
        }
        const QString collectionError =
            collectionCode == FERROUS_MIGRATE_OK ? QString() : takeError();

        const QString error = sanitizeMessage(
            !settingsError.isEmpty() ? settingsError : collectionError);
        QMetaObject::invokeMethod(
            this,
            [this, settingsCode, collectionCode, settingsJson, collectionJson, error]() {
                handlePrepared(settingsCode, collectionCode, settingsJson, collectionJson, error);
            },
            Qt::QueuedConnection);
    }));
    return true;
}

void MigrateBridge::handlePrepared(qint32 settingsCode, qint32 collectionCode,
                                   const QString &settingsJson,
                                   const QString &collectionJson, const QString &error)
{
    // The converted documents are about to be applied under the classic active
    // names. Hold the debounced profile writes until adopt() commits them, so a
    // settings save cannot land under the old name first.
    if (m_engine && m_engine->profileStore())
        m_engine->profileStore()->beginAdoption();

    // The conversion documents contain secrets. They stay in this function and
    // in m_pending*; they are never printed, never exposed and cleared by
    // clearImportResult().
    if (m_applySettings) {
        if (settingsCode != FERROUS_MIGRATE_OK) {
            failImport(error.isEmpty() ? QStringLiteral("The settings conversion failed.")
                                       : error);
            return;
        }
        const QJsonDocument document = QJsonDocument::fromJson(settingsJson.toUtf8());
        if (!document.isObject()
            || !document.object().value(QStringLiteral("settings")).isObject()) {
            failImport(QStringLiteral("The settings conversion returned no settings document."));
            return;
        }
        m_pendingSettingsJson = QString::fromUtf8(
            QJsonDocument(document.object().value(QStringLiteral("settings")).toObject())
                .toJson(QJsonDocument::Compact));
    }

    if (m_applyCollection) {
        if (collectionCode != FERROUS_MIGRATE_OK) {
            failImport(error.isEmpty() ? QStringLiteral("The scene collection conversion failed.")
                                       : error);
            return;
        }
        const QJsonDocument document = QJsonDocument::fromJson(collectionJson.toUtf8());
        if (!document.isObject()
            || !document.object().value(QStringLiteral("collection")).isObject()) {
            failImport(QStringLiteral("The collection conversion returned no collection document."));
            return;
        }
        const QJsonObject collection =
            document.object().value(QStringLiteral("collection")).toObject();
        m_pendingCollectionJson = QString::fromUtf8(
            QJsonDocument(collection).toJson(QJsonDocument::Compact));
        for (const QJsonValue &value : collection.value(QStringLiteral("scenes")).toArray())
            m_expectedScenes << value.toObject().value(QStringLiteral("name")).toString();
    }

    if (!m_engine || !m_engine->running()) {
        failImport(QStringLiteral("The engine is not running."));
        return;
    }

    if (!m_applySettings) {
        proceedToCollection();
        return;
    }

    setImportState(QStringLiteral("settings"),
                   QStringLiteral("Applying settings through the engine…"));
    m_engine->applySettingsAsync(m_pendingSettingsJson);

    // The engine reports completion with the settings_applied/_failed event. A
    // synchronous fallback (older DLL) never emits it, so check the status line
    // once; in-flight/queued/retrying states keep waiting for the event.
    const QString status = m_engine->statusJson();
    QString line;
    for (const QString &candidate : status.split(QLatin1Char('\n'))) {
        if (candidate.startsWith(QStringLiteral("Settings apply: "))) {
            line = candidate.mid(16).trimmed();
            break;
        }
    }
    const bool inFlight = m_engine->state() == QLatin1String("applying")
        || line.contains(QStringLiteral("queued"))
        || line.contains(QStringLiteral("retrying"))
        || line.contains(QStringLiteral("busy"))
        || line.contains(QStringLiteral("again"));
    if (inFlight)
        m_applyTimeout.start();
    else if (line.startsWith(QStringLiteral("OK")) || line.contains(QStringLiteral("applied")))
        proceedToCollection();
    else
        failImport(line.isEmpty()
                       ? QStringLiteral("The engine did not accept the settings.")
                       : QStringLiteral("The engine refused the settings: %1").arg(line));
}

void MigrateBridge::proceedToCollection()
{
    m_applyTimeout.stop();

    if (!m_applyCollection) {
        finishImport();
        return;
    }

    if (!m_engine) {
        failImport(QStringLiteral("The engine is not running."));
        return;
    }

    setImportState(QStringLiteral("collection"),
                   QStringLiteral("Applying the scene collection…"));
    m_collectionTicks = 0;
    if (!m_engine->setCollectionJson(m_pendingCollectionJson)) {
        failImport(QStringLiteral("The engine refused the collection: %1")
                       .arg(m_engine->collectionStatus()));
        return;
    }
    m_collectionTimer.start();
}

void MigrateBridge::pollCollection()
{
    const QStringList present = engineSceneNames();
    bool complete = true;
    for (const QString &name : m_expectedScenes) {
        if (!present.contains(name)) {
            complete = false;
            break;
        }
    }
    if (complete || m_expectedScenes.isEmpty()) {
        m_collectionTimer.stop();
        finishImport();
        return;
    }
    if (++m_collectionTicks >= kCollectionWaitTicks) {
        m_collectionTimer.stop();
        failImport(QStringLiteral("The engine collection did not show the imported scenes (%1).")
                       .arg(m_engine ? m_engine->collectionStatus() : QStringLiteral("no engine")));
    }
}

void MigrateBridge::finishImport()
{
    const int scenes = m_counts.value(QStringLiteral("scenes")).toInt();
    const int sources = m_counts.value(QStringLiteral("sources")).toInt();
    QStringList parts;
    if (m_applySettings)
        parts << QStringLiteral("settings");
    if (m_applyCollection) {
        parts << QStringLiteral("%1 scene(s) / %2 source(s)")
                     .arg(scenes)
                     .arg(sources);
    }
    QString summary =
        QStringLiteral("Migration complete: %1. The engine re-read the result; nothing else "
                       "was changed.")
            .arg(parts.join(QStringLiteral(" and ")));

    // Save the applied documents under the classic active names before the done
    // flag, so "imported" never means an empty store. The engine's serialisation
    // is what the session actually holds, not the pre-apply conversion.
    ProfileStore *store = (m_engine != nullptr) ? m_engine->profileStore() : nullptr;
    if (store != nullptr) {
        const QString profileName = m_activeProfile.trimmed().isEmpty()
                                        ? QStringLiteral("Default")
                                        : m_activeProfile;
        const QString collectionName = m_activeCollection.trimmed().isEmpty()
                                           ? QStringLiteral("Default")
                                           : m_activeCollection;
        const QString appliedSettings =
            m_applySettings && m_engine != nullptr ? m_engine->settingsJson() : QString();
        const QString appliedCollection =
            m_applyCollection && m_engine != nullptr ? m_engine->collectionJson() : QString();
        bool saved = store->adopt(profileName, collectionName, appliedSettings,
                                  appliedCollection);
        if (saved) {
            QString writeError;
            saved = store->flush(&writeError);
            if (!saved)
                qWarning().noquote() << "[migrate] profile store flush failed:" << writeError;
        }
        if (!saved) {
            failImport(QStringLiteral("The converted profile could not be written to %1.")
                           .arg(QDir::toNativeSeparators(store->root())));
            return;
        }
    }

    // Drop the secret-bearing documents; the engine has them now.
    m_pendingSettingsJson.clear();
    m_pendingCollectionJson.clear();

    // The dock layout is the shell's own: it is built from the plan by
    // DockLayoutController, which validates, snapshots and rolls back. A
    // refusal is reported but does not fail the settings/collection import.
    if (m_canApply) {
        applyLayoutPlan(m_fullLayoutPlanJson);
        if (m_layoutApplyState == QLatin1String("applied"))
            summary += QLatin1Char(' ') + m_layoutApplyText;
        else if (!m_layoutApplyText.isEmpty())
            summary += QLatin1Char(' ') + m_layoutApplyText;
    }

    setImportState(QStringLiteral("applied"), summary);
    markDone(QStringLiteral("imported"));
    qInfo().noquote() << "[migrate] import applied: settings:" << (m_applySettings ? "yes" : "no")
                      << "| collection:" << (m_applyCollection ? "yes" : "no")
                      << "| scenes:" << m_expectedScenes.size()
                      << "| engine scenes:" << engineSceneNames().size()
                      << "(no secret logged)";
}

void MigrateBridge::failImport(const QString &message)
{
    m_applyTimeout.stop();
    m_collectionTimer.stop();
    if (m_engine && m_engine->profileStore())
        m_engine->profileStore()->cancelAdoption();
    m_pendingSettingsJson.clear();
    m_pendingCollectionJson.clear();
    setImportState(QStringLiteral("failed"), message);
    qWarning().noquote() << "[migrate] import failed:" << message;
}

void MigrateBridge::skipNow()
{
    if (m_importState == QLatin1String("converting")
        || m_importState == QLatin1String("settings")
        || m_importState == QLatin1String("collection")) {
        return;
    }
    setImportState(QStringLiteral("skipped"),
                   QStringLiteral("Migration skipped. This is remembered; use "
                                  "View → Settings… → Migrate from the classic app… to run it "
                                  "again."));
    markDone(QStringLiteral("skipped"));
}

QString MigrateBridge::verifyReport() const
{
    const auto count = [this](const char *key) {
        return m_counts.value(QString::fromLatin1(key)).toInt();
    };
    int mapped = 0;
    if (m_layout.contains(QStringLiteral("mapped")))
        mapped = m_layout.value(QStringLiteral("mapped")).toList().size();
    const int secretLeaks = planSecretLeaks();
    return QStringLiteral(
               "available=%1 | path=%2 | ABI=%3 | version=%4 | config=%5 | env=%6 | found=%7 | "
               "profiles=%8 | collections=%9 | settings=%10 | collection=%11 | canApply=%12 | "
               "nothing=%13 | blocking=%14 | planId=%15 | counts=scenes:%16,sources:%17,"
               "destinations:%18,hotkeys:%19 | drop=%20 | invalid=%21 | adjusted=%22 | "
               "skipped=%23 | warnings=%24 | layout=mapped:%25,floating:%26,simple:%27 | "
               "secrets=%28 | secretLeaks=%29 | done=%30/%31 | layoutApply=%32 | "
               "layoutPlanBytes=%33 | notCarried=%34")
        .arg(available() ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_libraryPath.isEmpty() ? QStringLiteral("-") : shortPath(m_libraryPath))
        .arg(m_abiVersionText.isEmpty() ? QStringLiteral("-") : m_abiVersionText)
        .arg(m_versionString.isEmpty() ? QStringLiteral("-") : m_versionString)
        .arg(m_configDir.isEmpty() ? QStringLiteral("-") : shortPath(m_configDir))
        .arg(m_envOverride ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_found ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_profiles.size())
        .arg(m_collections.size())
        .arg(m_settingsState)
        .arg(m_collectionState)
        .arg(m_canApply ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_nothingToMigrate ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_blocking.size())
        .arg(m_planId.isEmpty() ? QStringLiteral("-") : m_planId)
        .arg(count("scenes"))
        .arg(count("sources"))
        .arg(count("destinations"))
        .arg(count("hotkeys"))
        .arg(m_willDrop.size())
        .arg(m_invalidFields.size())
        .arg(m_adjustedFields.size())
        .arg(m_skippedSources.size())
        .arg(m_warnings.size())
        .arg(mapped)
        .arg(m_layout.value(QStringLiteral("floatingWindows")).toInt())
        .arg(m_layout.value(QStringLiteral("simpleMode")).toBool() ? QStringLiteral("yes")
                                                                   : QStringLiteral("no"))
        .arg(m_secrets.size())
        .arg(secretLeaks)
        .arg(m_done ? QStringLiteral("yes") : QStringLiteral("no"))
        .arg(m_doneReason.isEmpty() ? QStringLiteral("-") : m_doneReason)
        .arg(m_layoutApplyState)
        .arg(m_fullLayoutPlanJson.size())
        .arg(m_layoutNotCarried.size());
}

int MigrateBridge::planSecretLeaks() const
{
    if (!m_verifyMode)
        return 0;
    int hits = 0;
    for (const QString &secret : m_fixtureSecrets) {
        if (secret.isEmpty())
            continue;
        if (m_planJson.contains(secret))
            ++hits;
        if (m_discoveryJson.contains(secret))
            ++hits;
    }
    return hits;
}

QString MigrateBridge::writeFixtureForVerify(const QString &dir)
{
    if (!m_verifyMode)
        return QString();

    const QString folder = QDir(dir).absolutePath();
    if (!QDir().mkpath(folder + QStringLiteral("/profiles"))
        || !QDir().mkpath(folder + QStringLiteral("/collections"))) {
        return QString();
    }

    // A realistic legacy profile: a current dock layout, fields the current
    // types cannot represent (so the plan drops them by path), an unsupported
    // source kind and a clone of it (so the plan lists skipped sources), and
    // four distinctive secret values that must never appear in the plan.
    static const char *kLayout = "(surfaces:[Main((nodes:[Linear((rect:(min:(x:0.0,y:0.0)"
        ",max:(x:1440.0,y:860.0)),dir:Horizontal,children:[(1),(2),(3)],shares:[0.19,0.5994,"
        "0.2106],fully_collapsed:false,collapsed_leaf_count:0)),Leaf((rect:(min:(x:0.0,y:0.0),"
        "max:(x:1440.0,y:860.0)),viewport:(min:(x:0.0,y:0.0),max:(x:1440.0,y:860.0)),tabs:["
        "Scenes,Sources],active:(0),scroll:0.0,collapsed:false,tab_bar_hidden:false)),Leaf((rect:("
        "min:(x:0.0,y:0.0),max:(x:1440.0,y:860.0)),viewport:(min:(x:0.0,y:0.0),max:(x:1440.0,"
        "y:860.0)),tabs:[Preview],active:(0),scroll:0.0,collapsed:false,tab_bar_hidden:false)),"
        "Leaf((rect:(min:(x:0.0,y:0.0),max:(x:1440.0,y:860.0)),viewport:(min:(x:0.0,y:0.0),"
        "max:(x:1440.0,y:860.0)),tabs:[Controls,Mixer,Stats],active:(1),scroll:0.0,collapsed:"
        "false,tab_bar_hidden:false))],focused_node:Some((2)),collapsed:false,"
        "collapsed_leaf_count:0)),Window((nodes:[Leaf((rect:(min:(x:0.0,y:0.0),max:(x:1440.0,"
        "y:860.0)),viewport:(min:(x:0.0,y:0.0),max:(x:1440.0,y:860.0)),tabs:[Soundboard,Custom("
        "3)],active:(0),scroll:0.0,collapsed:false,tab_bar_hidden:false))],focused_node:None,"
        "collapsed:false,collapsed_leaf_count:0),(screen_rect:Some((min:(x:300.0,y:200.0),max:("
        "x:940.0,y:580.0))),dragged:false,next_position:None,next_size:None,expanded_height:None,"
        "new:false,minimized:false))],focused_surface:Some((0)))";

    const QString streamSecret = QStringLiteral("VERIFY-STREAM-KEY-9d2a");
    const QString remoteSecret = QStringLiteral("VERIFY-REMOTE-PW-7q");
    const QString destinationSecret = QStringLiteral("VERIFY-DEST-KEY-k3");
    const QString linkSecret = QStringLiteral("VERIFY-LINK-PIN-2f");

    QJsonObject video{
        {QStringLiteral("base_width"), 1280},
        {QStringLiteral("base_height"), 720},
        {QStringLiteral("output_width"), 1280},
        {QStringLiteral("output_height"), 720},
        {QStringLiteral("fps"), 30},
        {QStringLiteral("legacy_scaler"), QStringLiteral("bicubic")},
    };
    QJsonObject stream{
        {QStringLiteral("service"), QStringLiteral("Twitch")},
        {QStringLiteral("server"), QStringLiteral("rtmp://verify.invalid/app")},
        {QStringLiteral("key"), streamSecret},
    };
    QJsonObject record{
        {QStringLiteral("folder"), QStringLiteral("C:/verify/Videos")},
        {QStringLiteral("format"), QStringLiteral("Mkv")},
    };
    QJsonObject remote{
        {QStringLiteral("enabled"), false},
        {QStringLiteral("port"), 4455},
        {QStringLiteral("password"), remoteSecret},
        {QStringLiteral("allow_network"), false},
    };
    QJsonObject destination{
        {QStringLiteral("enabled"), false},
        {QStringLiteral("name"), QStringLiteral("Verify dest")},
        {QStringLiteral("server"), QStringLiteral("rtmp://verify.invalid/live")},
        {QStringLiteral("key"), destinationSecret},
    };
    QJsonObject link{
        {QStringLiteral("enabled"), false},
        {QStringLiteral("name"), QStringLiteral("Laptop")},
        {QStringLiteral("pin"), linkSecret},
        {QStringLiteral("port"), 5000},
    };
    QJsonObject hotkey{
        {QStringLiteral("keys"), QStringLiteral("Ctrl+Shift+R")},
        {QStringLiteral("action"), QStringLiteral("toggle_recording")},
    };
    QJsonObject ui{
        {QStringLiteral("layout_rev"), 2},
        {QStringLiteral("simple_mode"), false},
        {QStringLiteral("layout"), QString::fromLatin1(kLayout)},
    };
    QJsonObject settings{
        {QStringLiteral("video"), video},
        {QStringLiteral("stream"), stream},
        {QStringLiteral("record"), record},
        {QStringLiteral("remote"), remote},
        {QStringLiteral("destinations"), QJsonArray{destination}},
        {QStringLiteral("links"), QJsonArray{link}},
        {QStringLiteral("hotkeys"), QJsonArray{hotkey}},
        {QStringLiteral("ui"), ui},
        {QStringLiteral("verify_unknown_block"),
         QJsonObject{{QStringLiteral("dropped"), true}}},
    };

    const auto item = [](int id, const QString &name, const QJsonObject &source) {
        return QJsonObject{
            {QStringLiteral("id"), id},
            {QStringLiteral("name"), name},
            {QStringLiteral("source"), source},
            {QStringLiteral("visible"), true},
            {QStringLiteral("locked"), false},
            {QStringLiteral("keep_running"), false},
            {QStringLiteral("transform"),
             QJsonObject{
                 {QStringLiteral("x"), 0.0},
                 {QStringLiteral("y"), 0.0},
                 {QStringLiteral("scale_x"), 1.0},
                 {QStringLiteral("scale_y"), 1.0},
                 {QStringLiteral("crop"), QJsonArray{0, 0, 0, 0}},
                 {QStringLiteral("opacity"), 1.0},
             }},
        };
    };
    QJsonObject game{
        {QStringLiteral("name"), QStringLiteral("Verify Game")},
        {QStringLiteral("items"),
         QJsonArray{
             item(1, QStringLiteral("Display"),
                  QJsonObject{{QStringLiteral("kind"), QStringLiteral("display_capture")},
                              {QStringLiteral("monitor_index"), 0},
                              {QStringLiteral("capture_cursor"), true},
                              {QStringLiteral("max_fps"), 0}}),
             item(2, QStringLiteral("Hologram"),
                  QJsonObject{{QStringLiteral("kind"), QStringLiteral("hologram")},
                              {QStringLiteral("depth"), 3}}),
             item(3, QStringLiteral("Clone of Hologram"),
                  QJsonObject{{QStringLiteral("kind"), QStringLiteral("clone")},
                              {QStringLiteral("source"), 2}}),
         }},
    };
    QJsonObject overlay{
        {QStringLiteral("name"), QStringLiteral("Verify Overlay")},
        {QStringLiteral("items"),
         QJsonArray{
             item(4, QStringLiteral("Title"),
                  QJsonObject{{QStringLiteral("kind"), QStringLiteral("text")},
                              {QStringLiteral("text"), QStringLiteral("Hello")},
                              {QStringLiteral("size"), 48.0},
                              {QStringLiteral("bgra"), QJsonArray{255, 255, 255, 255}}}),
         }},
    };
    QJsonObject collection{
        {QStringLiteral("scenes"), QJsonArray{game, overlay}},
        {QStringLiteral("current"), 0},
        {QStringLiteral("next_id"), 5},
        {QStringLiteral("transition"),
         QJsonObject{{QStringLiteral("kind"),
                      QJsonObject{{QStringLiteral("kind"), QStringLiteral("fade")}}},
                     {QStringLiteral("duration_ms"), 300}}},
    };

    const auto writeFile = [](const QString &path, const QJsonObject &object) {
        QSaveFile file(path);
        if (!file.open(QIODevice::WriteOnly))
            return false;
        file.write(QJsonDocument(object).toJson(QJsonDocument::Indented));
        return file.commit();
    };

    if (!writeFile(QDir(folder).filePath(QStringLiteral("profiles/Default.json")), settings)
        || !writeFile(QDir(folder).filePath(QStringLiteral("collections/Default.json")),
                      collection)
        || !writeFile(QDir(folder).filePath(QStringLiteral("active.json")),
                      QJsonObject{{QStringLiteral("profile"), QStringLiteral("Default")},
                                  {QStringLiteral("collection"), QStringLiteral("Default")}})) {
        return QString();
    }

    m_fixtureSecrets = QStringList{streamSecret, remoteSecret, destinationSecret, linkSecret};
    // The crate documents FERROUS_CONFIG_DIR as the config-folder override;
    // discovery and the active-path resolution both honour it at call time.
    qputenv("FERROUS_CONFIG_DIR", QDir::toNativeSeparators(folder).toUtf8());
    qInfo().noquote() << "[migrate] verify fixture written:" << shortPath(folder)
                      << "| secrets:" << m_fixtureSecrets.size() << "(values not logged)";
    return folder;
}

QString MigrateBridge::writeLayoutFixturesForVerify(const QString &dir)
{
    if (!m_verifyMode)
        return QString();

    const QString folder = QDir(dir).absolutePath();
    if (!QDir().mkpath(folder))
        return QString();

    // A classic layout that exercises every mapping rule the shell has: two
    // columns (a horizontal split), a tab group of three (Controls/Mixer/Stats,
    // third tab current), one floating window (Properties, 500x400 at 300,200)
    // and one panel closed by absence (Soundboard). `ui.simple_mode` is true and
    // `ui.layout_rev` is 2, so the crate keeps the flag (rev<2 would turn it
    // off for an arranged layout).
    static const char *kClassicLayout =
        "(surfaces:[Main((nodes:[Linear((rect:(min:(x:0.0,y:0.0),max:(x:1440.0,y:860.0)),"
        "dir:Horizontal,children:[(1),(2)],shares:[0.25,0.75],fully_collapsed:false,"
        "collapsed_leaf_count:0)),Leaf((rect:(min:(x:0.0,y:0.0),max:(x:360.0,y:860.0)),"
        "viewport:(min:(x:0.0,y:0.0),max:(x:360.0,y:860.0)),tabs:[Scenes,Sources],active:(0),"
        "scroll:0.0,collapsed:false,tab_bar_hidden:false)),Linear((rect:(min:(x:360.0,y:0.0),"
        "max:(x:1440.0,y:860.0)),dir:Vertical,children:[(3),(4)],shares:[0.7,0.3],"
        "fully_collapsed:false,collapsed_leaf_count:0)),Leaf((rect:(min:(x:360.0,y:0.0),"
        "max:(x:1440.0,y:602.0)),viewport:(min:(x:360.0,y:0.0),max:(x:1440.0,y:602.0)),"
        "tabs:[Preview],active:(0),scroll:0.0,collapsed:false,tab_bar_hidden:false)),"
        "Leaf((rect:(min:(x:360.0,y:602.0),max:(x:1440.0,y:860.0)),viewport:(min:(x:360.0,"
        "y:602.0),max:(x:1440.0,y:860.0)),tabs:[Controls,Mixer,Stats],active:(2),scroll:0.0,"
        "collapsed:false,tab_bar_hidden:false))],focused_node:Some((2)),collapsed:false,"
        "collapsed_leaf_count:0)),Window((nodes:[Leaf((rect:(min:(x:0.0,y:0.0),max:(x:500.0,"
        "y:400.0)),viewport:(min:(x:0.0,y:0.0),max:(x:500.0,y:400.0)),tabs:[Properties],"
        "active:(0),scroll:0.0,collapsed:false,tab_bar_hidden:false))],focused_node:None,"
        "collapsed:false,collapsed_leaf_count:0),(screen_rect:Some((min:(x:300.0,y:200.0),"
        "max:(x:800.0,y:600.0))),dragged:false,next_position:None,next_size:None,"
        "expanded_height:None,new:false,minimized:false))],focused_surface:Some((0)))";

    const QString layoutText = QString::fromLatin1(kClassicLayout);
    const QString ronPath = QDir(folder).filePath(QStringLiteral("classic-layout.ron"));
    const QString profilePath =
        QDir(folder).filePath(QStringLiteral("classic-layout-profile.json"));

    {
        QSaveFile file(ronPath);
        if (!file.open(QIODevice::WriteOnly))
            return QString();
        file.write(layoutText.toUtf8());
        if (!file.commit())
            return QString();
    }

    // A profile document (not a bare RON file) so Simple mode travels with it.
    const QJsonObject ui {
        { QStringLiteral("layout_rev"), 2 },
        { QStringLiteral("simple_mode"), true },
        { QStringLiteral("layout"), layoutText },
    };
    {
        QSaveFile file(profilePath);
        if (!file.open(QIODevice::WriteOnly))
            return QString();
        file.write(QJsonDocument(QJsonObject { { QStringLiteral("ui"), ui } })
                       .toJson(QJsonDocument::Indented));
        if (!file.commit())
            return QString();
    }

    // The crate converts the profile into the neutral plan; the shell never
    // parses RON itself. Kept so the evidence run applies the exact same
    // document a real import does.
    m_validFixturePlan = layoutPlan(profilePath);
    if (!m_validFixturePlan.isEmpty()) {
        QSaveFile file(QDir(folder).filePath(QStringLiteral("classic-layout.plan.json")));
        if (file.open(QIODevice::WriteOnly)) {
            file.write(m_validFixturePlan.toUtf8());
            file.commit();
        }
    }

    // Deliberately invalid: an unknown dock id, a declared one-id tab group
    // that contradicts the tree, and a floating rect with a negative width.
    // The shell must refuse it before touching a single dock.
    m_invalidFixturePlan = QStringLiteral(R"({
  "schema": "ferrous.layout.plan/1",
  "state": "ok",
  "simple_mode": false,
  "main": {
    "type": "split",
    "dir": "horizontal",
    "children": [
      { "share": 0.3, "node": { "type": "tabs", "group": "g1",
                                "tabs": ["scenes", "sources"], "active": 0 } },
      { "share": 0.7, "node": { "type": "tabs", "group": "g2",
                                "tabs": ["preview", "nonsense"], "active": 0 } }
    ]
  },
  "floating": [
    { "id": "float1", "tree": { "type": "tabs", "group": "g3",
                                "tabs": ["properties"], "active": 0 },
      "rect": { "x": 100, "y": 100, "w": -40, "h": 300 } }
  ],
  "groups": [
    { "id": "g1", "tabs": ["scenes", "sources"] },
    { "id": "g9", "tabs": ["stats"] }
  ],
  "docks": []
})");
    {
        QSaveFile file(QDir(folder).filePath(QStringLiteral("classic-layout-invalid.plan.json")));
        if (file.open(QIODevice::WriteOnly)) {
            file.write(m_invalidFixturePlan.toUtf8());
            file.commit();
        }
    }

    qInfo().noquote() << "[migrate] layout fixtures written:" << shortPath(folder)
                      << "| plan bytes:" << m_validFixturePlan.size()
                      << "| invalid plan bytes:" << m_invalidFixturePlan.size();
    return folder;
}

QString MigrateBridge::validLayoutFixturePlan() const
{
    return m_verifyMode ? m_validFixturePlan : QString();
}

QString MigrateBridge::invalidLayoutFixturePlan() const
{
    return m_verifyMode ? m_invalidFixturePlan : QString();
}
