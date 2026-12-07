#include "configbridge.h"

#include "enginebridge.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonValue>
#include <QJSValue>
#include <QMetaObject>
#include <QRunnable>
#include <QTimer>

#include <functional>

namespace {

constexpr int kPresetWaitMs = 15000;

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString jsonString(const QJsonObject &object, const char *key)
{
    return object.value(QLatin1String(key)).toString();
}

bool jsonBool(const QJsonObject &object, const char *key, bool fallback = false)
{
    const QJsonValue value = object.value(QLatin1String(key));
    return value.isBool() ? value.toBool() : fallback;
}

// A readable one-line timestamp for the presets combo; never touches settings.
QString timestampText(qint64 unixSecs)
{
    if (unixSecs <= 0)
        return QStringLiteral("unknown date");
    return QDateTime::fromSecsSinceEpoch(unixSecs).toString(QStringLiteral("yyyy-MM-dd"));
}

// QML passes JS arrays/objects either as QVariantList/QVariantMap or, in some
// invokable paths, as a QJSValue wrapper. Convert both shapes recursively so a
// list field cannot silently become null.
QJsonValue toJsonValue(const QVariant &value)
{
    if (!value.isValid() || value.isNull())
        return QJsonValue(QJsonValue::Null);

    if (value.userType() == qMetaTypeId<QJSValue>())
        return toJsonValue(value.value<QJSValue>().toVariant());

    if (value.userType() == QMetaType::QVariantList) {
        QJsonArray array;
        for (const QVariant &item : value.toList())
            array.append(toJsonValue(item));
        return array;
    }

    if (value.userType() == QMetaType::QVariantMap) {
        QJsonObject object;
        const QVariantMap map = value.toMap();
        for (auto it = map.constBegin(); it != map.constEnd(); ++it)
            object.insert(it.key(), toJsonValue(it.value()));
        return object;
    }

    return QJsonValue::fromVariant(value);
}

} // namespace

// One preset call on the one-thread pool. The crate documents presets as small
// but real file I/O, so it stays off the GUI thread. The task captures only the
// resolved function pointers and copies of its arguments; it never dereferences
// the bridge while running. Completion is posted back to the bridge through the
// application object so a destroyed bridge simply drops the result.
class PresetRunnable final : public QRunnable
{
public:
    using Task = std::function<ConfigBridge::PresetResult()>;

    PresetRunnable(Task task, QPointer<ConfigBridge> bridge)
        : m_task(std::move(task))
        , m_bridge(std::move(bridge))
    {
        setAutoDelete(true);
    }

    void run() override
    {
        const ConfigBridge::PresetResult result = m_task();
        QMetaObject::invokeMethod(
            QCoreApplication::instance(),
            [bridge = m_bridge, result]() {
                if (bridge)
                    bridge->finishPreset(result);
            },
            Qt::QueuedConnection);
    }

private:
    Task m_task;
    QPointer<ConfigBridge> m_bridge;
};

ConfigBridge::ConfigBridge(EngineBridge *engine, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
{
    // Presets share one process-wide lock inside the crate; one worker keeps
    // ordering obvious and avoids piling up blocked threads.
    m_presetPool.setMaxThreadCount(1);

    // The async apply normally reports settings_applied / settings_failed. If
    // the engine bridge gives up before either arrives, do not leave Apply
    // stuck in "applying" forever.
    m_applyTimeout.setSingleShot(true);
    m_applyTimeout.setInterval(15000);
    connect(&m_applyTimeout, &QTimer::timeout, this, [this]() {
        if (!m_busy)
            return;
        m_busy = false;
        setApplyState(QStringLiteral("failed"),
                      QStringLiteral("No settings result from the engine (timed out)"));
        qWarning().noquote() << "[config] apply timed out waiting for the engine";
        emit applyChanged();
    });

    if (m_engine) {
        connect(m_engine, &EngineBridge::eventLogged, this, &ConfigBridge::onEngineEvent);
        connect(m_engine, &EngineBridge::statusChanged, this,
                &ConfigBridge::onEngineStatusChanged);
    }

    loadLibrary();
    if (available()) {
        loadSchema();
        if (available()) {
            refreshDocument(false);
            refreshPresets();
        }
    }
}

ConfigBridge::~ConfigBridge()
{
    m_shuttingDown = true;
    m_applyTimeout.stop();
    // Workers only call the DLL and copy strings; waiting here keeps the
    // QLibrary alive until no worker can touch it. Any result already queued
    // captures a QPointer and will be discarded after destruction.
    m_presetPool.waitForDone(kPresetWaitMs);
}

bool ConfigBridge::available() const
{
    return m_abiOk && m_abiVersionFn && m_versionStringFn && m_lastErrorFn && m_stringFreeFn
        && m_schemaJsonFn && m_validateJsonFn && m_presetsJsonFn && m_presetSaveFn
        && m_presetLoadFn && m_presetDeleteFn && m_presetImportFn && m_presetExportFn;
}

void ConfigBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_CONFIG_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_config_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_config_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_config_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_config_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_config_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        // A queued preset completion must never jump into an unloaded module.
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[config] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_config_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-config-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[config] library not found; Settings disabled";
        return;
    }

    m_abiVersionFn = resolveAs<AbiVersionFn>(m_library, "ferrous_config_abi_version");
    m_versionStringFn = resolveAs<VersionStringFn>(m_library, "ferrous_config_version_string");
    m_lastErrorFn = resolveAs<LastErrorFn>(m_library, "ferrous_config_last_error");
    m_stringFreeFn = resolveAs<StringFreeFn>(m_library, "ferrous_config_string_free");
    m_schemaJsonFn = resolveAs<SchemaJsonFn>(m_library, "ferrous_config_schema_json");
    m_validateJsonFn =
        resolveAs<ValidateJsonFn>(m_library, "ferrous_config_validate_json");
    m_presetsJsonFn = resolveAs<PresetsJsonFn>(m_library, "ferrous_config_presets_json");
    m_presetSaveFn = resolveAs<PresetSaveFn>(m_library, "ferrous_config_preset_save");
    m_presetLoadFn = resolveAs<PresetLoadFn>(m_library, "ferrous_config_preset_load");
    m_presetDeleteFn = resolveAs<PresetDeleteFn>(m_library, "ferrous_config_preset_delete");
    m_presetImportFn = resolveAs<PresetImportFn>(m_library, "ferrous_config_preset_import");
    m_presetExportFn = resolveAs<PresetExportFn>(m_library, "ferrous_config_preset_export");

    if (!m_abiVersionFn || !m_versionStringFn || !m_lastErrorFn || !m_stringFreeFn) {
        m_detail = QStringLiteral("config DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[config]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersionFn();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_CONFIG_ABI_VERSION) {
        m_detail = QStringLiteral("config ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_CONFIG_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[config]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_schemaJsonFn)
        missing << QStringLiteral("schema_json");
    if (!m_validateJsonFn)
        missing << QStringLiteral("validate_json");
    if (!m_presetsJsonFn)
        missing << QStringLiteral("presets_json");
    if (!m_presetSaveFn)
        missing << QStringLiteral("preset_save");
    if (!m_presetLoadFn)
        missing << QStringLiteral("preset_load");
    if (!m_presetDeleteFn)
        missing << QStringLiteral("preset_delete");
    if (!m_presetImportFn)
        missing << QStringLiteral("preset_import");
    if (!m_presetExportFn)
        missing << QStringLiteral("preset_export");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("config DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[config]" << m_detail;
        return;
    }

    m_versionString = QString::fromUtf8(m_versionStringFn());
    m_abiOk = true;
    qInfo().noquote() << "[config] loaded" << shortPath(m_libraryPath)
                      << "| ABI" << m_abiVersionText << "|" << m_versionString;
}

void ConfigBridge::loadSchema()
{
    char *raw = nullptr;
    const FerrousConfigCode code = m_schemaJsonFn(&raw);
    if (code != FERROUS_CONFIG_OK || raw == nullptr) {
        m_detail = QStringLiteral("schema_json failed (~%1): %2")
                       .arg(-code)
                       .arg(QString::fromUtf8(m_lastErrorFn() ? m_lastErrorFn() : ""));
        qWarning().noquote() << "[config]" << m_detail;
        if (raw)
            m_stringFreeFn(raw);
        m_abiOk = false;
        return;
    }

    const QJsonDocument document = QJsonDocument::fromJson(QByteArray(raw));
    m_stringFreeFn(raw);
    if (!document.isObject()) {
        m_detail = QStringLiteral("schema_json returned malformed JSON");
        qWarning().noquote() << "[config]" << m_detail;
        m_abiOk = false;
        return;
    }

    const QJsonObject root = document.object();
    m_schemaId = jsonString(root, "schema");
    if (m_schemaId != QLatin1String("ferrous.config.schema/1")) {
        m_detail = QStringLiteral("unexpected schema id '%1'").arg(m_schemaId);
        qWarning().noquote() << "[config]" << m_detail;
        m_abiOk = false;
        return;
    }

    QVariantList tabs;
    QVariantList fields;
    for (const QJsonValue &tabValue : root.value(QStringLiteral("tabs")).toArray()) {
        const QJsonObject tab = tabValue.toObject();
        const QString tabId = jsonString(tab, "id");
        const QString tabLabel = jsonString(tab, "label");
        QVariantList groups;
        for (const QJsonValue &groupValue : tab.value(QStringLiteral("groups")).toArray()) {
            const QJsonObject group = groupValue.toObject();
            const QString groupId = jsonString(group, "id");
            const QString groupLabel = jsonString(group, "label");
            QVariantList groupFields;
            for (const QJsonValue &fieldValue : group.value(QStringLiteral("fields")).toArray()) {
                const QJsonObject field = fieldValue.toObject();
                const QVariantMap map =
                    makeFieldMap(field, tabId, tabLabel, groupId, groupLabel);
                groupFields << map;
                fields << map;
                m_fieldByPath.insert(jsonString(field, "path"), field);
            }
            groups << QVariantMap{{QStringLiteral("id"), groupId},
                                  {QStringLiteral("label"), groupLabel},
                                  {QStringLiteral("fields"), groupFields}};
        }
        tabs << QVariantMap{{QStringLiteral("id"), tabId},
                            {QStringLiteral("label"), tabLabel},
                            {QStringLiteral("groups"), groups}};
    }

    m_schema = root.toVariantMap();
    m_tabs = tabs;
    m_allFields = fields;
    emit schemaChanged();
    qInfo().noquote() << "[config] schema loaded:" << m_schemaId << "| tabs:" << m_tabs.size()
                      << "| fields:" << m_allFields.size() << "| ABI:" << m_abiVersionText;
}

QString ConfigBridge::displayValue(const QVariantMap &field, const QJsonValue &value) const
{
    if (value.isUndefined() || value.isNull())
        return QStringLiteral("\u2014");
    // Enum labels first: an enum value can be a string or a number.
    for (const QVariant &optionValue : field.value(QStringLiteral("options")).toList()) {
        const QVariantMap option = optionValue.toMap();
        if (option.value(QStringLiteral("value")).toJsonValue() == value)
            return option.value(QStringLiteral("label")).toString();
    }
    if (value.isBool())
        return value.toBool() ? QStringLiteral("On") : QStringLiteral("Off");
    if (value.isArray()) {
        QStringList parts;
        for (const QJsonValue &part : value.toArray())
            parts << QString::number(part.toDouble(), 'g', 6);
        return parts.join(QStringLiteral(" \u00d7 "));
    }
    if (value.isObject())
        return QString::fromUtf8(QJsonDocument(value.toObject()).toJson(QJsonDocument::Compact));
    if (value.isString()) {
        const QString text = value.toString();
        return text.isEmpty() ? QStringLiteral("\u2014") : text;
    }
    if (value.isDouble()) {
        const double number = value.toDouble();
        if (qFuzzyCompare(number, qRound64(number)))
            return QString::number(qRound64(number));
        return QString::number(number, 'g', 6);
    }
    QJsonArray array;
    array.append(value);
    return QString::fromUtf8(QJsonDocument(array).toJson(QJsonDocument::Compact));
}

QVariantMap ConfigBridge::makeFieldMap(const QJsonObject &field, const QString &tabId,
                                       const QString &tabLabel, const QString &groupId,
                                       const QString &groupLabel) const
{
    QVariantMap map = field.toVariantMap();
    map.insert(QStringLiteral("tabId"), tabId);
    map.insert(QStringLiteral("tabLabel"), tabLabel);
    map.insert(QStringLiteral("groupId"), groupId);
    map.insert(QStringLiteral("groupLabel"), groupLabel);

    QString haystack = jsonString(field, "path") + QLatin1Char(' ')
                     + jsonString(field, "label") + QLatin1Char(' ')
                     + jsonString(field, "help") + QLatin1Char(' ');
    for (const QJsonValue &keyword : field.value(QStringLiteral("keywords")).toArray())
        haystack += keyword.toString() + QLatin1Char(' ');
    map.insert(QStringLiteral("searchText"), haystack.toLower());
    return map;
}

void ConfigBridge::setSearchQuery(const QString &query)
{
    if (query == m_searchQuery)
        return;
    m_searchQuery = query;
    rebuildFiltered();
    emit searchChanged();
}

void ConfigBridge::rebuildFiltered()
{
    m_filtered.clear();
    const QString needle = m_searchQuery.trimmed().toLower();
    if (needle.isEmpty())
        return;

    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        if (field.value(QStringLiteral("searchText")).toString().contains(needle))
            m_filtered << field;
    }
}

QVariantList ConfigBridge::fields(const QString &tabId) const
{
    QVariantList result;
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        if (field.value(QStringLiteral("tabId")).toString() == tabId)
            result << field;
    }
    return result;
}

QVariantMap ConfigBridge::fieldForPath(const QString &path) const
{
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        if (field.value(QStringLiteral("path")).toString() == path)
            return field;
    }

    QVariantMap best;
    int bestLength = 0;
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        const QString candidate = field.value(QStringLiteral("path")).toString();
        if (candidate.isEmpty())
            continue;
        if (path.startsWith(candidate + QLatin1Char('.'))
            || path.startsWith(candidate + QLatin1Char('['))) {
            if (candidate.size() > bestLength) {
                best = field;
                bestLength = candidate.size();
            }
        }
    }
    return best;
}

QJsonValue ConfigBridge::valueAt(const QJsonObject &root, const QString &path)
{
    QJsonValue current = root;
    for (const QString &segment : path.split(QLatin1Char('.'), Qt::SkipEmptyParts)) {
        if (!current.isObject())
            return QJsonValue(QJsonValue::Undefined);
        current = current.toObject().value(segment);
        if (current.isUndefined())
            return QJsonValue(QJsonValue::Undefined);
    }
    return current;
}

bool ConfigBridge::setAt(QJsonObject &root, const QString &path, const QJsonValue &value)
{
    const QStringList segments = path.split(QLatin1Char('.'), Qt::SkipEmptyParts);
    if (segments.isEmpty())
        return false;

    // QJsonObject is implicitly shared and copies on write, so build the
    // nested object on the way back out instead of holding a pointer into it.
    std::function<QJsonObject(QJsonObject, int)> insert =
        [&](QJsonObject object, int index) -> QJsonObject {
        if (index == segments.size() - 1) {
            object.insert(segments.at(index), value);
            return object;
        }
        QJsonObject child = object.value(segments.at(index)).toObject();
        object.insert(segments.at(index),
                      insert(child, index + 1));
        return object;
    };
    root = insert(root, 0);
    return true;
}

QVariant ConfigBridge::value(const QString &path) const
{
    const QJsonValue found = valueAt(m_document, path);
    if (found.isUndefined() || found.isNull())
        return QVariant();
    return found.toVariant();
}

QJsonValue ConfigBridge::coerceValue(const QJsonObject &field, const QVariant &value) const
{
    if (!value.isValid() || value.isNull())
        return QJsonValue(QJsonValue::Null);

    const QString kind = jsonString(field, "kind");
    if (kind == QLatin1String("bool"))
        return QJsonValue(value.toBool());

    if (kind == QLatin1String("int")) {
        bool ok = false;
        const double number = value.toDouble(&ok);
        if (!ok)
            return QJsonValue(QJsonValue::Null);
        return QJsonValue(static_cast<qint64>(qRound64(number)));
    }

    if (kind == QLatin1String("float")) {
        bool ok = false;
        const double number = value.toDouble(&ok);
        if (!ok)
            return QJsonValue(QJsonValue::Null);
        return QJsonValue(number);
    }

    if (kind == QLatin1String("text") || kind == QLatin1String("path")
        || kind == QLatin1String("color")) {
        return QJsonValue(value.toString());
    }

    if (kind == QLatin1String("enum")) {
        const QJsonArray options = field.value(QStringLiteral("options")).toArray();
        for (const QJsonValue &optionValue : options) {
            const QJsonValue candidate =
                optionValue.toObject().value(QStringLiteral("value"));
            if (candidate == toJsonValue(value))
                return candidate;
        }
        // An unknown enum value is kept as given; validate() reports it.
        return toJsonValue(value);
    }

    if (kind == QLatin1String("multiselect")) {
        bool ok = false;
        const double number = value.toDouble(&ok);
        if (!ok)
            return QJsonValue(QJsonValue::Null);
        return QJsonValue(static_cast<qint64>(qRound64(number)));
    }

    if (kind == QLatin1String("size")) {
        const QJsonValue array = toJsonValue(value);
        if (!array.isArray() || array.toArray().size() != 2)
            return QJsonValue(QJsonValue::Null);
        QJsonArray pair;
        for (const QJsonValue &part : array.toArray())
            pair.append(static_cast<qint64>(qRound64(part.toDouble())));
        return QJsonValue(pair);
    }

    if (kind == QLatin1String("object")) {
        const QJsonValue object = toJsonValue(value);
        if (object.isObject())
            return object;
        if (value.userType() == QMetaType::QString) {
            const QJsonDocument parsed = QJsonDocument::fromJson(value.toString().toUtf8());
            if (parsed.isObject())
                return QJsonValue(parsed.object());
        }
        return QJsonValue(QJsonValue::Null);
    }

    if (kind == QLatin1String("list"))
        return toJsonValue(value);

    return toJsonValue(value);
}

bool ConfigBridge::setValue(const QString &path, const QVariant &value)
{
    if (m_busy) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: an apply is already in flight"));
        return false;
    }
    const auto it = m_fieldByPath.constFind(path);
    if (it == m_fieldByPath.constEnd()) {
        setLastError(QStringLiteral("unknown settings field '%1'").arg(path));
        return false;
    }

    const QJsonValue coerced = coerceValue(it.value(), value);
    if (coerced.isUndefined()) {
        setLastError(QStringLiteral("cannot convert the value for '%1'").arg(path));
        return false;
    }
    setAt(m_document, path, coerced);
    ++m_revision;

    // A new edit supersedes the last apply result (the footer should not keep
    // showing "Refused: ..." after the user changed something).
    if (m_applyState != QLatin1String("applying")) {
        m_applyState = QStringLiteral("idle");
        m_applyText.clear();
    }

    const bool wasDirty = m_dirty;
    const QString previousRestart = m_restartNotice;
    revalidate();
    updateDirtyState();
    updateRestartNotice();

    emit revisionChanged();
    emit fieldChanged(path);
    if (wasDirty != m_dirty || previousRestart != m_restartNotice)
        emit editStateChanged();
        emit changesChanged();
    // canApply depends on the error list and the engine state.
    emit applyChanged();
    return true;
}

bool ConfigBridge::dirty() const
{
    return m_dirty;
}

QVariantMap ConfigBridge::validate()
{
    revalidate();
    emit validationChanged();
    emit applyChanged();
    return QVariantMap{{QStringLiteral("ok"), m_errors.isEmpty()},
                       {QStringLiteral("errors"), m_errors},
                       {QStringLiteral("warnings"), m_warnings}};
}

void ConfigBridge::revalidate()
{
    m_errors.clear();
    m_warnings.clear();
    if (!m_validateJsonFn || m_document.isEmpty())
        return;

    const QByteArray request =
        QJsonDocument(m_document).toJson(QJsonDocument::Compact);
    char *raw = nullptr;
    const FerrousConfigCode code = m_validateJsonFn(request.constData(), &raw);
    if (code != FERROUS_CONFIG_OK || raw == nullptr) {
        // A negative code means the call failed, not that the settings are bad.
        m_errors << QVariantMap{{QStringLiteral("path"), QString()},
                                {QStringLiteral("code"), QStringLiteral("call_failed")},
                                {QStringLiteral("message"),
                                 QStringLiteral("validator failed (~%1)").arg(-code)}};
        if (raw)
            m_stringFreeFn(raw);
        return;
    }

    const QJsonDocument document = QJsonDocument::fromJson(QByteArray(raw));
    m_stringFreeFn(raw);
    if (!document.isObject())
        return;

    const QJsonObject report = document.object();
    for (const QJsonValue &entry : report.value(QStringLiteral("errors")).toArray())
        m_errors << entry.toObject().toVariantMap();
    for (const QJsonValue &entry : report.value(QStringLiteral("warnings")).toArray())
        m_warnings << entry.toObject().toVariantMap();

    emit validationChanged();
}

void ConfigBridge::updateDirtyState()
{
    const bool next = m_document != m_baseDocument;
    const bool changed = next != m_dirty;
    m_dirty = next;
    if (changed)
        emit editStateChanged();
        emit changesChanged();
    // The staged rail can change while `dirty` stays true (edit one field,
    // then another), so it has its own notification.
    emit changesChanged();
}

QVariantList ConfigBridge::changes() const
{
    QVariantList out;
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        const QString path = field.value(QStringLiteral("path")).toString();
        if (path.isEmpty())
            continue;
        const QJsonValue before = valueAt(m_baseDocument, path);
        const QJsonValue after = valueAt(m_document, path);
        if (before == after)
            continue;
        out << QVariantMap{
            {QStringLiteral("path"), path},
            {QStringLiteral("label"), field.value(QStringLiteral("label"))},
            {QStringLiteral("tabLabel"), field.value(QStringLiteral("tabLabel"))},
            {QStringLiteral("groupLabel"), field.value(QStringLiteral("groupLabel"))},
            {QStringLiteral("oldText"), displayValue(field, before)},
            {QStringLiteral("newText"), displayValue(field, after)},
            {QStringLiteral("restart"),
             field.value(QStringLiteral("affects")).toString() == QLatin1String("restart")},
        };
    }
    return out;
}

void ConfigBridge::revertPath(const QString &path)
{
    if (path.isEmpty())
        return;
    const QJsonValue base = valueAt(m_baseDocument, path);
    setValue(path, base.isUndefined() ? QVariant() : base.toVariant());
}

void ConfigBridge::updateRestartNotice()
{
    QStringList labels;
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        if (field.value(QStringLiteral("affects")).toString() != QLatin1String("restart"))
            continue;
        const QString path = field.value(QStringLiteral("path")).toString();
        if (valueAt(m_document, path) == valueAt(m_baseDocument, path))
            continue;
        labels << field.value(QStringLiteral("label")).toString();
    }

    QString notice;
    if (labels.size() == 1) {
        notice = QStringLiteral("%1 takes effect on restart").arg(labels.constFirst());
    } else if (labels.size() > 1) {
        const QStringList head = labels.mid(0, 3);
        notice = QStringLiteral("%1 take effect on restart").arg(head.join(QStringLiteral(", ")));
        if (labels.size() > 3)
            notice += QStringLiteral(" and %1 more").arg(labels.size() - 3);
    }

    if (notice != m_restartNotice) {
        m_restartNotice = notice;
        emit editStateChanged();
        emit changesChanged();
    }
}

bool ConfigBridge::engineReady() const
{
    if (m_verifyEngineReadyValid)
        return m_verifyEngineReady;
    return m_engine && m_engine->running() && m_engine->ready();
}

bool ConfigBridge::canApply() const
{
    return available() && m_documentLive && !m_busy && m_errors.isEmpty() && engineReady();
}

QString ConfigBridge::takeLastError() const
{
    if (!m_lastErrorFn)
        return QString();
    const char *text = m_lastErrorFn();
    return text ? QString::fromUtf8(text) : QString();
}

void ConfigBridge::setLastError(const QString &error)
{
    m_lastError = error;
    if (!error.isEmpty())
        qWarning().noquote() << "[config]" << error;
    emit stateChanged();
}

void ConfigBridge::setApplyState(const QString &state, const QString &text)
{
    if (state == m_applyState && text == m_applyText)
        return;
    m_applyState = state;
    m_applyText = text;
    emit applyChanged();
}

QString ConfigBridge::document() const
{
    if (m_document.isEmpty())
        return QString();
    return QString::fromUtf8(QJsonDocument(m_document).toJson(QJsonDocument::Compact));
}

QString ConfigBridge::sourceText() const
{
    if (!documentLoaded())
        return QStringLiteral("no settings document");
    if (m_documentLive)
        return QStringLiteral("live engine document");
    return QStringLiteral("schema defaults (engine not running)");
}

QJsonObject ConfigBridge::defaultsDocument() const
{
    QJsonObject document;
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        const QString path = field.value(QStringLiteral("path")).toString();
        if (path.isEmpty())
            continue;
        const QJsonValue fallback = QJsonValue::fromVariant(field.value(QStringLiteral("default")));
        setAt(document, path, fallback);
    }
    return document;
}

bool ConfigBridge::refreshDocument(bool force)
{
    if (!available())
        return false;
    if (m_dirty && !force)
        return m_documentLive;

    const QString text = m_engine ? m_engine->settingsJson() : QString();
    if (!text.isEmpty()) {
        const QJsonDocument document = QJsonDocument::fromJson(text.toUtf8());
        if (document.isObject()) {
            m_document = document.object();
            m_baseDocument = m_document;
            m_documentLive = true;
            m_dirty = false;
            m_revision++;
            m_applyState = QStringLiteral("idle");
            m_applyText.clear();
            revalidate();
            updateRestartNotice();
            emit revisionChanged();
            emit documentChanged();
            emit editStateChanged();
            emit changesChanged();
            emit validationChanged();
            emit applyChanged();
            return true;
        }
    }

    // No engine yet: show the schema defaults so the window is still usable.
    // Apply stays disabled (canApply requires a live document).
    m_document = defaultsDocument();
    m_baseDocument = m_document;
    m_documentLive = false;
    m_dirty = false;
    m_revision++;
    m_applyState = QStringLiteral("idle");
    m_applyText.clear();
    revalidate();
    updateRestartNotice();
    emit revisionChanged();
    emit documentChanged();
    emit editStateChanged();
    emit changesChanged();
    emit validationChanged();
    emit applyChanged();
    return false;
}

void ConfigBridge::revert()
{
    m_document = m_baseDocument;
    m_dirty = false;
    ++m_revision;
    revalidate();
    updateRestartNotice();
    m_applyState = QStringLiteral("idle");
    m_applyText.clear();
    emit revisionChanged();
    emit documentChanged();
    emit editStateChanged();
    emit changesChanged();
    emit validationChanged();
    emit applyChanged();
}

bool ConfigBridge::resetDefaults()
{
    QJsonObject next = m_document;
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        const QString path = field.value(QStringLiteral("path")).toString();
        if (path.isEmpty())
            continue;
        setAt(next, path,
              QJsonValue::fromVariant(field.value(QStringLiteral("default"))));
    }
    m_document = next;
    ++m_revision;
    revalidate();
    updateDirtyState();
    updateRestartNotice();
    emit revisionChanged();
    emit documentChanged();
    emit validationChanged();
    emit applyChanged();
    return true;
}

QString ConfigBridge::errorAt(const QString &path) const
{
    for (const QVariant &entry : m_errors) {
        const QVariantMap error = entry.toMap();
        const QString candidate = error.value(QStringLiteral("path")).toString();
        if (candidate == path || candidate.startsWith(path + QLatin1Char('.'))
            || candidate.startsWith(path + QLatin1Char('[')))
            return error.value(QStringLiteral("message")).toString();
    }
    return QString();
}

QString ConfigBridge::warningAt(const QString &path) const
{
    for (const QVariant &entry : m_warnings) {
        const QVariantMap warning = entry.toMap();
        const QString candidate = warning.value(QStringLiteral("path")).toString();
        if (candidate == path || candidate.startsWith(path + QLatin1Char('.'))
            || candidate.startsWith(path + QLatin1Char('[')))
            return warning.value(QStringLiteral("message")).toString();
    }
    return QString();
}

bool ConfigBridge::apply()
{
    if (!available()) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: the configuration service is unavailable"));
        return false;
    }
    if (m_busy) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: an apply is already in flight"));
        return false;
    }
    if (!m_documentLive) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: no live settings document (engine not running)"));
        qWarning().noquote() << "[config] apply refused: no live document";
        return false;
    }
    if (!engineReady()) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: the engine is not running"));
        qWarning().noquote() << "[config] apply refused: engine not running";
        return false;
    }
    if (m_engine == nullptr) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: no engine bridge"));
        return false;
    }

    revalidate();
    if (!m_errors.isEmpty()) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: fix %1 error%2 first")
                          .arg(m_errors.size())
                          .arg(m_errors.size() == 1 ? QString() : QStringLiteral("s")));
        qWarning().noquote() << "[config] apply refused:" << m_errors.size() << "errors";
        emit validationChanged();
        return false;
    }

    // The document is already the whole settings object: never merge it into
    // the engine's copy as a patch.
    const QByteArray utf8 = QJsonDocument(m_document).toJson(QJsonDocument::Compact);
    if (utf8.isEmpty()) {
        setApplyState(QStringLiteral("refused"),
                      QStringLiteral("Refused: empty settings document"));
        return false;
    }

    m_busy = true;
    setApplyState(QStringLiteral("applying"), QStringLiteral("Applying settings..."));
    m_applyTimeout.start();
    qInfo().noquote() << "[config] apply: queueing the full document ("
                      << utf8.size() << "bytes," << m_allFields.size() << "schema fields"
                      << (m_restartNotice.isEmpty() ? QString() : QStringLiteral(", restart pending"))
                      << ")";
    m_engine->applySettingsAsync(QString::fromUtf8(utf8));
    emit applyChanged();
    return true;
}

void ConfigBridge::onEngineStatusChanged()
{
    const bool live = m_engine && m_engine->ready();
    if (live && !m_documentLive && !m_dirty && available())
        refreshDocument(true);
    emit applyChanged();
}

void ConfigBridge::onEngineEvent(const QString &kind, const QString &message, bool error)
{
    if (kind == QLatin1String("settings_applied")) {
        if (!m_busy) {
            // A startup or migration apply we did not drive: re-read the
            // engine's document so the Settings window shows the persisted
            // values, not the defaults it captured while the engine started.
            if (!m_dirty)
                refreshDocument(true);
            return;
        }
        m_busy = false;
        m_applyTimeout.stop();
        m_baseDocument = m_document;
        m_dirty = false;
        m_documentLive = true;
        updateRestartNotice();
        setApplyState(QStringLiteral("applied"), QStringLiteral("Settings applied"));
        qInfo().noquote() << "[config] apply completed: settings_applied";
        emit editStateChanged();
        emit changesChanged();
        emit applyChanged();
    } else if (kind == QLatin1String("settings_failed")) {
        if (!m_busy)
            return;
        m_busy = false;
        m_applyTimeout.stop();
        setApplyState(QStringLiteral("failed"),
                      message.isEmpty() ? QStringLiteral("Settings failed") : message);
        qWarning().noquote() << "[config] apply failed:" << message;
        emit applyChanged();
    } else if (error && m_busy) {
        // Do not clear busy on unrelated errors; settings_failed is the signal.
    }
}

// ---------------------------------------------------------------------------
// Presets

void ConfigBridge::enqueuePreset(const QString &operation, const QString &name,
                                 const QString &path, const QString &settingsJson)
{
    if (!available()) {
        m_presetStatus = QStringLiteral("Preset unavailable: configuration service missing");
        emit presetsChanged();
        emit presetResult(operation, false, m_presetStatus);
        return;
    }
    if (m_shuttingDown)
        return;

    const PresetSaveFn saveFn = m_presetSaveFn;
    const PresetLoadFn loadFn = m_presetLoadFn;
    const PresetDeleteFn deleteFn = m_presetDeleteFn;
    const PresetImportFn importFn = m_presetImportFn;
    const PresetExportFn exportFn = m_presetExportFn;
    const PresetsJsonFn listFn = m_presetsJsonFn;
    const StringFreeFn freeFn = m_stringFreeFn;
    const LastErrorFn errorFn = m_lastErrorFn;

    PresetRunnable::Task task = [operation, name, path, settingsJson, saveFn, loadFn,
                                 deleteFn, importFn, exportFn, listFn, freeFn,
                                 errorFn]() -> PresetResult {
        PresetResult result;
        result.operation = operation;
        result.name = name;
        char *raw = nullptr;
        FerrousConfigCode code = FERROUS_CONFIG_OK;

        if (operation == QLatin1String("list")) {
            code = listFn(&raw);
        } else if (operation == QLatin1String("save")) {
            code = saveFn(name.toUtf8().constData(), settingsJson.toUtf8().constData());
        } else if (operation == QLatin1String("load")) {
            code = loadFn(name.toUtf8().constData(), &raw);
        } else if (operation == QLatin1String("delete")) {
            code = deleteFn(name.toUtf8().constData());
        } else if (operation == QLatin1String("import")) {
            code = importFn(path.toUtf8().constData(), &raw);
        } else if (operation == QLatin1String("export")) {
            code = exportFn(path.toUtf8().constData(), name.toUtf8().constData());
        }

        if (raw != nullptr) {
            result.raw = QString::fromUtf8(raw);
            if (freeFn)
                freeFn(raw);
        }

        result.ok = code == FERROUS_CONFIG_OK;
        if (!result.ok) {
            // Read the thread-local error immediately: success does not clear it.
            const char *text = errorFn ? errorFn() : nullptr;
            result.error = text ? QString::fromUtf8(text) : QString();
            if (result.error.isEmpty())
                result.error = QStringLiteral("call failed (~%1)").arg(-code);
        }
        return result;
    };

    ++m_pendingPresetOps;
    m_presetStatus = QStringLiteral("Working...");
    emit presetsChanged();
    m_presetPool.start(new PresetRunnable(std::move(task), QPointer<ConfigBridge>(this)));
}

void ConfigBridge::finishPreset(const PresetResult &result)
{
    if (m_shuttingDown)
        return;
    if (m_pendingPresetOps > 0)
        --m_pendingPresetOps;

    const QString operation = result.operation;
    if (!result.ok) {
        m_presetStatus = QStringLiteral("%1 failed: %2")
                             .arg(operation, result.error);
        qWarning().noquote() << "[config] preset" << operation << "failed:" << result.error;
        emit presetsChanged();
        emit presetResult(operation, false, result.error);
        return;
    }

    if (operation == QLatin1String("list")) {
        applyPresetList(result.raw.toUtf8());
        m_presetStatus = QStringLiteral("%1 preset%2")
                             .arg(m_presets.size())
                             .arg(m_presets.size() == 1 ? QString() : QStringLiteral("s"));
    } else if (operation == QLatin1String("load")) {
        applyPresetLoad(result.name, result.raw.toUtf8());
        m_presetStatus = QStringLiteral("Loaded '%1' into the window (not applied)")
                             .arg(result.name);
        emit presetResult(operation, true, m_presetStatus);
    } else if (operation == QLatin1String("save")) {
        m_presetStatus = QStringLiteral("Saved '%1'").arg(result.name);
        emit presetResult(operation, true, m_presetStatus);
        refreshPresets();
    } else if (operation == QLatin1String("delete")) {
        m_presetStatus = QStringLiteral("Deleted '%1'").arg(result.name);
        emit presetResult(operation, true, m_presetStatus);
        refreshPresets();
    } else if (operation == QLatin1String("import")) {
        QJsonArray names;
        const QJsonDocument document = QJsonDocument::fromJson(result.raw.toUtf8());
        if (document.isArray())
            names = document.array();
        QStringList list;
        for (const QJsonValue &value : names)
            list << value.toString();
        m_presetStatus = list.isEmpty()
                             ? QStringLiteral("Imported no presets")
                             : QStringLiteral("Imported %1").arg(list.join(QStringLiteral(", ")));
        emit presetResult(operation, true, m_presetStatus);
        refreshPresets();
    } else if (operation == QLatin1String("export")) {
        m_presetStatus = QStringLiteral("Exported '%1'").arg(result.name);
        emit presetResult(operation, true, m_presetStatus);
    }

    emit presetsChanged();
}

void ConfigBridge::applyPresetList(const QByteArray &raw)
{
    const QJsonDocument document = QJsonDocument::fromJson(raw);
    if (!document.isObject())
        return;
    const QJsonObject root = document.object();
    m_presetPath = jsonString(root, "path");

    QVariantList presets;
    for (const QJsonValue &entry : root.value(QStringLiteral("presets")).toArray()) {
        const QJsonObject preset = entry.toObject();
        const qint64 created =
            static_cast<qint64>(preset.value(QStringLiteral("created_unix_secs")).toDouble());
        const qint64 bytes =
            static_cast<qint64>(preset.value(QStringLiteral("bytes")).toDouble());
        presets << QVariantMap{{QStringLiteral("name"), jsonString(preset, "name")},
                               {QStringLiteral("created"), created},
                               {QStringLiteral("createdText"), timestampText(created)},
                               {QStringLiteral("bytes"), bytes}};
    }
    m_presets = presets;
    emit presetsChanged();
}

void ConfigBridge::applyPresetLoad(const QString &name, const QByteArray &raw)
{
    const QJsonDocument document = QJsonDocument::fromJson(raw);
    if (!document.isObject()) {
        m_presetStatus = QStringLiteral("Preset '%1' is not a settings object").arg(name);
        return;
    }

    QJsonObject loaded = document.object();
    // The service never stores secrets: keep the ones the window already has.
    mergeSecrets(loaded, m_document);

    m_document = loaded;
    ++m_revision;
    revalidate();
    updateDirtyState();
    updateRestartNotice();
    m_applyState = QStringLiteral("idle");
    m_applyText.clear();
    emit revisionChanged();
    emit documentChanged();
    emit editStateChanged();
    emit changesChanged();
    emit validationChanged();
    emit applyChanged();
}

bool ConfigBridge::isSecretLeaf(const QString &key)
{
    const QString lower = key.toLower();
    if (lower == QLatin1String("key") || lower == QLatin1String("pin")
        || lower == QLatin1String("password") || lower == QLatin1String("token")
        || lower == QLatin1String("secret") || lower == QLatin1String("passphrase"))
        return true;
    return lower.endsWith(QLatin1String("_key")) || lower.endsWith(QLatin1String("_pin"))
        || lower.endsWith(QLatin1String("_password")) || lower.endsWith(QLatin1String("_token"))
        || lower.endsWith(QLatin1String("_secret")) || lower.endsWith(QLatin1String("_passphrase"));
}

void ConfigBridge::mergeSecrets(QJsonObject &target, const QJsonObject &current)
{
    for (auto it = current.constBegin(); it != current.constEnd(); ++it) {
        const QString &key = it.key();
        const QJsonValue currentValue = it.value();
        if (isSecretLeaf(key) && currentValue.isString()
            && !currentValue.toString().isEmpty()) {
            target.insert(key, currentValue);
            continue;
        }
        QJsonValue targetValue = target.value(key);
        if (targetValue.isObject() && currentValue.isObject()) {
            QJsonObject child = targetValue.toObject();
            mergeSecrets(child, currentValue.toObject());
            target.insert(key, child);
        } else if (targetValue.isArray() && currentValue.isArray()) {
            QJsonArray targetArray = targetValue.toArray();
            const QJsonArray currentArray = currentValue.toArray();
            for (int i = 0; i < targetArray.size() && i < currentArray.size(); ++i) {
                if (targetArray.at(i).isObject() && currentArray.at(i).isObject()) {
                    QJsonObject child = targetArray.at(i).toObject();
                    mergeSecrets(child, currentArray.at(i).toObject());
                    targetArray.replace(i, child);
                }
            }
            target.insert(key, targetArray);
        }
    }
}

bool ConfigBridge::refreshPresets()
{
    enqueuePreset(QStringLiteral("list"), QString(), QString(), QString());
    return available();
}

bool ConfigBridge::savePreset(const QString &name)
{
    if (m_document.isEmpty()) {
        m_presetStatus = QStringLiteral("Save failed: no settings document");
        emit presetsChanged();
        return false;
    }
    enqueuePreset(QStringLiteral("save"), name, QString(), document());
    return true;
}

bool ConfigBridge::loadPreset(const QString &name)
{
    if (m_busy) {
        m_presetStatus = QStringLiteral("Load refused: an apply is in flight");
        emit presetsChanged();
        return false;
    }
    enqueuePreset(QStringLiteral("load"), name, QString(), QString());
    return true;
}

bool ConfigBridge::deletePreset(const QString &name)
{
    enqueuePreset(QStringLiteral("delete"), name, QString(), QString());
    return true;
}

bool ConfigBridge::importPreset(const QString &path)
{
    enqueuePreset(QStringLiteral("import"), QString(), path, QString());
    return true;
}

bool ConfigBridge::exportPreset(const QString &path, const QString &name)
{
    enqueuePreset(QStringLiteral("export"), name, path, QString());
    return true;
}

QString ConfigBridge::report() const
{
    QStringList parts;
    parts << QStringLiteral("config %1").arg(available() ? QStringLiteral("available")
                                                         : QStringLiteral("unavailable"));
    if (!m_abiVersionText.isEmpty())
        parts << QStringLiteral("ABI %1").arg(m_abiVersionText);
    if (!m_schemaId.isEmpty())
        parts << m_schemaId;
    parts << QStringLiteral("tabs %1").arg(m_tabs.size());
    parts << QStringLiteral("fields %1").arg(m_allFields.size());
    parts << QStringLiteral("document %1").arg(documentLoaded()
                                                  ? (m_documentLive ? QStringLiteral("live")
                                                                    : QStringLiteral("defaults"))
                                                  : QStringLiteral("none"));
    parts << QStringLiteral("dirty %1").arg(m_dirty ? QStringLiteral("yes")
                                                     : QStringLiteral("no"));
    parts << QStringLiteral("errors %1").arg(m_errors.size());
    parts << QStringLiteral("warnings %1").arg(m_warnings.size());
    parts << QStringLiteral("presets %1").arg(m_presets.size());
    if (!m_presetPath.isEmpty())
        parts << QStringLiteral("presetStore %1").arg(shortPath(m_presetPath));
    return parts.join(QStringLiteral(" | "));
}

QString ConfigBridge::secretState(const QString &path) const
{
    const QJsonValue found = valueAt(m_document, path);
    if (found.isUndefined() || found.isNull())
        return QStringLiteral("absent");
    if (found.isString())
        return found.toString().isEmpty() ? QStringLiteral("empty") : QStringLiteral("set");
    return QStringLiteral("set");
}

bool ConfigBridge::isSecret(const QString &path) const
{
    const auto it = m_fieldByPath.constFind(path);
    return it != m_fieldByPath.constEnd() && jsonBool(it.value(), "secret");
}

QString ConfigBridge::secretReport() const
{
    // Only presence, never the content. A top-level secret plus the two known
    // nested list keys is enough to prove masking and log hygiene.
    QStringList parts;
    QStringList secretPaths;
    for (const QVariant &entry : m_allFields) {
        const QVariantMap field = entry.toMap();
        if (field.value(QStringLiteral("secret")).toBool())
            secretPaths << field.value(QStringLiteral("path")).toString();
    }
    for (const QString &path : secretPaths) {
        parts << QStringLiteral("%1 masked (%2)").arg(path, secretState(path));
    }

    // Prove no secret value leaked into the diagnostics this class exposes.
    QString combined = report() + QLatin1Char(' ') + m_applyText + QLatin1Char(' ')
                     + m_presetStatus + QLatin1Char(' ') + m_lastError;
    bool leaked = false;
    for (const QString &path : secretPaths) {
        const QJsonValue found = valueAt(m_document, path);
        if (found.isString() && !found.toString().isEmpty()
            && combined.contains(found.toString())) {
            leaked = true;
        }
    }
    parts << (leaked ? QStringLiteral("LEAK DETECTED") : QStringLiteral("no secret in diagnostics"));
    return parts.join(QStringLiteral("; "));
}

bool ConfigBridge::verifySetEngineReady(bool ready)
{
    if (!m_verifyMode)
        return false;
    m_verifyEngineReadyValid = true;
    m_verifyEngineReady = ready;
    if (ready && m_applyState == QLatin1String("refused")) {
        m_applyState = QStringLiteral("idle");
        m_applyText.clear();
    }
    qInfo().noquote() << "[config] (verify) engine-ready override:" << ready;
    emit applyChanged();
    return true;
}

bool ConfigBridge::verifySetValue(const QString &path, const QVariant &value)
{
    if (!m_verifyMode)
        return false;
    return setValue(path, value);
}

QString ConfigBridge::codeName(qint32 code)
{
    switch (code) {
    case FERROUS_CONFIG_OK: return QStringLiteral("ok");
    case FERROUS_CONFIG_E_INVALID: return QStringLiteral("invalid");
    case FERROUS_CONFIG_E_NOT_FOUND: return QStringLiteral("not_found");
    case FERROUS_CONFIG_E_EXISTS: return QStringLiteral("exists");
    case FERROUS_CONFIG_E_IO: return QStringLiteral("io");
    case FERROUS_CONFIG_E_CORRUPT: return QStringLiteral("corrupt");
    case FERROUS_CONFIG_E_VERSION: return QStringLiteral("version");
    case FERROUS_CONFIG_E_TOO_LARGE: return QStringLiteral("too_large");
    case FERROUS_CONFIG_E_PANIC: return QStringLiteral("panic");
    default: return QStringLiteral("code %1").arg(code);
    }
}
