#include "filtersbridge.h"

#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonParseError>
#include <QtGlobal>

namespace {

constexpr int kMaxMessage = 800;

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString clip(const QString &text)
{
    if (text.size() <= kMaxMessage)
        return text;
    return text.left(kMaxMessage) + QStringLiteral("…");
}

// Schema step -> editor decimals. The crate's steps are 1, 0.1, 0.01, 0.05…
int decimalsFor(double step)
{
    if (!(step > 0.0))
        return 2;
    int decimals = 0;
    double scaled = step;
    while (decimals < 3 && qAbs(scaled - qRound(scaled)) > 1e-9) {
        scaled *= 10.0;
        ++decimals;
    }
    return decimals;
}

// The schema's unit is appended to the value verbatim. Units that start with a
// symbol attach without a space (`10:1`, `12°`); word units get one (`3 dB`).
QString unitSuffix(const QString &unit)
{
    if (unit.isEmpty())
        return QString();
    const QChar first = unit.at(0);
    if (first == QLatin1Char(':') || first == QChar(0x00B0) || first == QLatin1Char('%')
        || first == QLatin1Char('/'))
        return unit;
    return QLatin1Char(' ') + unit;
}

QString valueText(const QJsonValue &value)
{
    if (value.isBool())
        return value.toBool() ? QStringLiteral("true") : QStringLiteral("false");
    if (value.isDouble()) {
        const double number = value.toDouble();
        if (qAbs(number - qRound(number)) < 1e-9)
            return QString::number(qRound(number));
        return QString::number(number, 'g', 6);
    }
    if (value.isString())
        return value.toString();
    if (value.isArray()) {
        QStringList parts;
        for (const QJsonValue &part : value.toArray())
            parts << valueText(part);
        return parts.join(QStringLiteral(", "));
    }
    return QString();
}

// The engine stores filter parameters as f32 and widens them back to f64 in the
// collection JSON (`opacity: 0.9` comes back as `0.9000000357627869`). An exact
// QJson comparison would label a successful write "not saved", so numeric
// leaves are compared at float precision; strings, bools and nulls stay exact.
bool numberEqual(double a, double b)
{
    if (a == b)
        return true;
    const float fa = static_cast<float>(a);
    const float fb = static_cast<float>(b);
    if (fa == fb)
        return true;
    const double scale = qMax(1.0, qMax(qAbs(a), qAbs(b)));
    return qAbs(a - b) <= 1e-6 * scale;
}

bool jsonFloatEqual(const QJsonValue &a, const QJsonValue &b)
{
    if (a.isDouble() && b.isDouble())
        return numberEqual(a.toDouble(), b.toDouble());
    if (a.isArray() && b.isArray()) {
        const QJsonArray left = a.toArray();
        const QJsonArray right = b.toArray();
        if (left.size() != right.size())
            return false;
        for (int i = 0; i < left.size(); ++i) {
            if (!jsonFloatEqual(left.at(i), right.at(i)))
                return false;
        }
        return true;
    }
    if (a.isObject() && b.isObject()) {
        const QJsonObject left = a.toObject();
        const QJsonObject right = b.toObject();
        if (left.size() != right.size())
            return false;
        for (auto it = left.constBegin(); it != left.constEnd(); ++it) {
            if (!right.contains(it.key()) || !jsonFloatEqual(it.value(), right.value(it.key())))
                return false;
        }
        return true;
    }
    return a == b;
}

bool chainsEqual(const QJsonArray &a, const QJsonArray &b)
{
    return jsonFloatEqual(QJsonValue(a), QJsonValue(b));
}

} // namespace

FiltersBridge::FiltersBridge(EngineBridge *engine, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
{
    loadLibrary();
    if (m_engine) {
        connect(m_engine, &EngineBridge::collectionChanged, this,
                &FiltersBridge::onCollectionChanged);
    }
    // FILTERS-AB: the status is a 4 Hz poll, and only while the pane is on screen with a live
    // request (`updatePreviewTimer`); with the comparison off this timer never runs.
    m_previewTimer.setInterval(250);
    m_previewTimer.setTimerType(Qt::CoarseTimer);
    connect(&m_previewTimer, &QTimer::timeout, this, &FiltersBridge::pollFilterPreview);
}

FiltersBridge::~FiltersBridge() = default;

bool FiltersBridge::available() const
{
    return m_abiOk && m_schemaFn != nullptr && m_validate != nullptr && m_describe != nullptr
        && m_add != nullptr && m_remove != nullptr && m_move != nullptr && m_setEnabled != nullptr
        && m_patch != nullptr && m_presetsJson != nullptr && m_presetSave != nullptr
        && m_presetLoad != nullptr && m_presetDelete != nullptr && m_presetImport != nullptr
        && m_presetExport != nullptr && m_stringFree != nullptr;
}

void FiltersBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_FILTERS_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_filters_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_filters_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_filters_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_filters_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_filters_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[filters] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_filters_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-filters-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[filters] library not found; Filters panel disabled";
        return;
    }

    m_abiVersion = resolveAs<AbiVersionFn>(m_library, "ferrous_filters_abi_version");
    m_versionStringFn = resolveAs<VersionStringFn>(m_library, "ferrous_filters_version_string");
    m_lastErrorFn = resolveAs<LastErrorFn>(m_library, "ferrous_filters_last_error");
    m_stringFree = resolveAs<StringFreeFn>(m_library, "ferrous_filters_string_free");
    m_schemaFn = resolveAs<OutJsonFn>(m_library, "ferrous_filters_schema_json");
    m_validate = resolveAs<ValidateFn>(m_library, "ferrous_filters_validate_json");
    m_checkPaths = resolveAs<ValidateFn>(m_library, "ferrous_filters_check_paths_json");
    m_describe = resolveAs<ValidateFn>(m_library, "ferrous_filters_describe_json");
    m_add = resolveAs<AddFn>(m_library, "ferrous_filters_add");
    m_remove = resolveAs<RemoveFn>(m_library, "ferrous_filters_remove");
    m_move = resolveAs<MoveFn>(m_library, "ferrous_filters_move");
    m_setEnabled = resolveAs<EnabledFn>(m_library, "ferrous_filters_set_enabled");
    m_patch = resolveAs<PatchFn>(m_library, "ferrous_filters_patch");
    m_presetsJson = resolveAs<OutJsonFn>(m_library, "ferrous_filters_presets_json");
    m_presetSave = resolveAs<PresetSaveFn>(m_library, "ferrous_filters_preset_save");
    m_presetLoad = resolveAs<PresetLoadFn>(m_library, "ferrous_filters_preset_load");
    m_presetDelete = resolveAs<PresetDeleteFn>(m_library, "ferrous_filters_preset_delete");
    m_presetImport = resolveAs<PresetImportFn>(m_library, "ferrous_filters_preset_import");
    m_presetExport = resolveAs<PresetExportFn>(m_library, "ferrous_filters_preset_export");

    if (!m_abiVersion || !m_lastErrorFn || !m_stringFree) {
        m_detail = QStringLiteral("Filters DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[filters]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersion();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_FILTERS_ABI_VERSION) {
        m_detail = QStringLiteral("Filters ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_FILTERS_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[filters]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_schemaFn)
        missing << QStringLiteral("schema_json");
    if (!m_validate)
        missing << QStringLiteral("validate_json");
    if (!m_describe)
        missing << QStringLiteral("describe_json");
    if (!m_add)
        missing << QStringLiteral("add");
    if (!m_remove)
        missing << QStringLiteral("remove");
    if (!m_move)
        missing << QStringLiteral("move");
    if (!m_setEnabled)
        missing << QStringLiteral("set_enabled");
    if (!m_patch)
        missing << QStringLiteral("patch");
    if (!m_presetsJson)
        missing << QStringLiteral("presets_json");
    if (!m_presetSave)
        missing << QStringLiteral("preset_save");
    if (!m_presetLoad)
        missing << QStringLiteral("preset_load");
    if (!m_presetDelete)
        missing << QStringLiteral("preset_delete");
    if (!m_presetImport)
        missing << QStringLiteral("preset_import");
    if (!m_presetExport)
        missing << QStringLiteral("preset_export");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Filters DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[filters]" << m_detail;
        return;
    }

    m_abiOk = true;
    if (!m_checkPaths)
        qWarning() << "[filters] check_paths_json missing; preset path warnings disabled";

    loadSchema();
    if (!m_schemaId.isEmpty())
        rebuildPresets();

    const QString version =
        m_versionStringFn ? QString::fromUtf8(m_versionStringFn()) : QStringLiteral("unknown");
    qInfo().noquote() << "[filters] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << version << "| schema" << m_schemaId
                      << "| video kinds" << m_videoKinds.size() << "| audio kinds"
                      << m_audioKinds.size() << "| planned"
                      << (m_videoPlanned.size() + m_audioPlanned.size());
}

void FiltersBridge::loadSchema()
{
    char *out = nullptr;
    const qint32 code = m_schemaFn ? m_schemaFn(&out) : FERROUS_FILTERS_E_INVALID;
    if (code != FERROUS_FILTERS_OK || out == nullptr) {
        m_detail = QStringLiteral("the filter schema could not be read: %1").arg(takeLastError());
        qWarning().noquote() << "[filters]" << m_detail;
        if (out)
            m_stringFree(out);
        return;
    }

    const QByteArray text(out);
    m_stringFree(out);
    QJsonParseError error {};
    const QJsonDocument document = QJsonDocument::fromJson(text, &error);
    if (!document.isObject()) {
        m_detail = QStringLiteral("the filter schema is not JSON: %1").arg(error.errorString());
        qWarning().noquote() << "[filters]" << m_detail;
        return;
    }

    m_schema = document.object().toVariantMap();
    m_schemaId = document.object().value(QStringLiteral("schema")).toString();
    const QJsonObject limits = document.object().value(QStringLiteral("limits")).toObject();
    m_maxChain = limits.value(QStringLiteral("max_filters_per_chain")).toInt(64);
    buildKinds();
    emit schemaChanged();
}

void FiltersBridge::buildKinds()
{
    m_kindTable.clear();
    m_videoKinds.clear();
    m_audioKinds.clear();
    m_videoGroups.clear();
    m_audioGroups.clear();
    m_videoPlanned.clear();
    m_audioPlanned.clear();

    const QJsonObject object = QJsonDocument::fromVariant(m_schema).object();
    const auto groupsFor = [](QJsonArray &kinds, QVariantList *groups) {
        for (const QJsonValue &value : kinds) {
            const QVariantMap kind = value.toObject().toVariantMap();
            const QString category = kind.value(QStringLiteral("category")).toString();
            int found = -1;
            for (int i = 0; i < groups->size(); ++i) {
                if ((*groups)[i].toMap().value(QStringLiteral("category")).toString() == category) {
                    found = i;
                    break;
                }
            }
            if (found < 0) {
                QVariantMap group;
                group[QStringLiteral("category")] = category;
                group[QStringLiteral("kinds")] = QVariantList();
                groups->append(group);
                found = groups->size() - 1;
            }
            QVariantMap group = (*groups)[found].toMap();
            QVariantList list = group.value(QStringLiteral("kinds")).toList();
            list.append(kind);
            group[QStringLiteral("kinds")] = list;
            (*groups)[found] = group;
        }
    };

    QJsonArray video;
    QJsonArray audio;
    for (const QJsonValue &value : object.value(QStringLiteral("kinds")).toArray()) {
        const QJsonObject kind = value.toObject();
        const QString media = kind.value(QStringLiteral("media")).toString();
        // The implemented/planned contract: only a kind that really runs is
        // offered. `planned` is never inserted into the menu.
        if (!kind.value(QStringLiteral("implemented")).toBool(false))
            continue;
        const QString id = kind.value(QStringLiteral("id")).toString();
        if (id.isEmpty() || (media != QStringLiteral("video") && media != QStringLiteral("audio")))
            continue;
        m_kindTable.insert(media + QLatin1Char('/') + id, kind);
        QVariantMap row;
        row[QStringLiteral("id")] = id;
        row[QStringLiteral("label")] = kind.value(QStringLiteral("label")).toString();
        row[QStringLiteral("category")] = kind.value(QStringLiteral("category")).toString();
        row[QStringLiteral("help")] = kind.value(QStringLiteral("help")).toString();
        row[QStringLiteral("media")] = media;
        if (media == QStringLiteral("video"))
            m_videoKinds.append(row);
        else
            m_audioKinds.append(row);
        if (media == QStringLiteral("video"))
            video.append(kind);
        else
            audio.append(kind);
    }

    groupsFor(video, &m_videoGroups);
    groupsFor(audio, &m_audioGroups);

    for (const QJsonValue &value : object.value(QStringLiteral("planned")).toArray()) {
        const QJsonObject entry = value.toObject();
        QVariantMap row;
        row[QStringLiteral("id")] = entry.value(QStringLiteral("id")).toString();
        row[QStringLiteral("label")] = entry.value(QStringLiteral("label")).toString();
        row[QStringLiteral("reason")] = entry.value(QStringLiteral("reason")).toString();
        row[QStringLiteral("media")] = entry.value(QStringLiteral("media")).toString();
        if (entry.value(QStringLiteral("media")).toString() == QStringLiteral("video"))
            m_videoPlanned.append(row);
        else
            m_audioPlanned.append(row);
    }

    emit mediaChanged();
}

QString FiltersBridge::takeLastError() const
{
    if (!m_lastErrorFn)
        return QString();
    const char *message = m_lastErrorFn();
    return message ? clip(QString::fromUtf8(message)) : QString();
}

QJsonArray FiltersBridge::chainFromText(const QByteArray &text) const
{
    const QJsonDocument document = QJsonDocument::fromJson(text);
    return document.isArray() ? document.array() : QJsonArray();
}

QString FiltersBridge::chainText(const QJsonArray &chain) const
{
    return QString::fromUtf8(QJsonDocument(chain).toJson(QJsonDocument::Compact));
}

QJsonArray &FiltersBridge::chainFor(const QString &media)
{
    return media == QStringLiteral("audio") ? m_audioChain : m_videoChain;
}

QJsonArray &FiltersBridge::currentChain()
{
    return chainFor(m_media);
}

const QJsonArray &FiltersBridge::currentChain() const
{
    return m_media == QStringLiteral("audio") ? m_audioChain : m_videoChain;
}

QJsonObject FiltersBridge::kindEntry(const QString &media, const QString &id) const
{
    return m_kindTable.value(media + QLatin1Char('/') + id);
}

void FiltersBridge::setStatus(const QString &status, const QString &error)
{
    m_status = status;
    m_lastError = clip(error);
    emit chainChanged();
}

bool FiltersBridge::dirty() const
{
    return !chainsEqual(m_videoChain, m_engineVideo)
        || !chainsEqual(m_audioChain, m_engineAudio);
}

bool FiltersBridge::canApply() const
{
    return available() && hasSource() && m_valid && dirty();
}

QString FiltersBridge::chainJson() const
{
    return chainText(currentChain());
}

void FiltersBridge::setMedia(const QString &media)
{
    const QString next = media == QStringLiteral("audio") ? QStringLiteral("audio")
                                                          : QStringLiteral("video");
    if (next == m_media)
        return;
    m_media = next;
    emit mediaChanged();
    rebuildRows();
    rebuildPresets();
}

QJsonObject FiltersBridge::sourceItem() const
{
    if (!m_engine || m_sourceId == 0)
        return {};
    const QJsonDocument document =
        QJsonDocument::fromJson(m_engine->collectionJson().toUtf8());
    if (!document.isObject())
        return {};
    const QJsonArray scenes = document.object().value(QStringLiteral("scenes")).toArray();
    for (const QJsonValue &scene : scenes) {
        for (const QJsonValue &item : scene.toObject().value(QStringLiteral("items")).toArray()) {
            const QJsonObject object = item.toObject();
            if (static_cast<qulonglong>(object.value(QStringLiteral("id")).toDouble(0.0))
                == m_sourceId)
                return object;
        }
    }
    return {};
}

void FiltersBridge::updateEngineChains(const QJsonObject &item)
{
    m_engineVideo = item.value(QStringLiteral("video_filters")).toArray();
    m_engineAudio = item.value(QStringLiteral("audio_filters")).toArray();
}

void FiltersBridge::adoptEngineChains()
{
    m_videoChain = m_engineVideo;
    m_audioChain = m_engineAudio;
}

void FiltersBridge::setSourceId(qulonglong id)
{
    if (id == m_sourceId && id != 0) {
        refresh();
        return;
    }
    // FILTERS-AB: a different item is a different picture. The request names the old item, so it
    // is withdrawn before the selection moves (the pane also unchecks its toggle).
    if (m_previewRequested)
        clearFilterPreview();
    m_sourceId = id;
    m_sourceName.clear();
    m_videoChain = QJsonArray();
    m_audioChain = QJsonArray();
    m_engineVideo = QJsonArray();
    m_engineAudio = QJsonArray();
    m_advanced.clear();
    if (id != 0) {
        const QJsonObject item = sourceItem();
        if (item.isEmpty()) {
            m_sourceId = 0;
            setStatus(QStringLiteral("the selected source is not in the collection"),
                      QStringLiteral("source id %1 was not found").arg(id));
            emit sourceChanged();
            rebuildRows();
            return;
        }
        m_sourceName = item.value(QStringLiteral("name")).toString();
        updateEngineChains(item);
        adoptEngineChains();
        m_status = QStringLiteral("chain loaded from the scene item");
        m_lastError.clear();
    } else {
        m_status = QStringLiteral("no source selected");
        m_lastError.clear();
    }
    emit sourceChanged();
    rebuildRows();
    emit chainChanged();
}

void FiltersBridge::refresh()
{
    if (!m_engine || m_sourceId == 0) {
        emit sourceChanged();
        return;
    }
    const QJsonObject item = sourceItem();
    if (item.isEmpty()) {
        m_sourceId = 0;
        m_sourceName.clear();
        m_videoChain = QJsonArray();
        m_audioChain = QJsonArray();
        m_engineVideo = QJsonArray();
        m_engineAudio = QJsonArray();
        setStatus(QStringLiteral("the selected source was removed"),
                  QStringLiteral("the source is no longer in the collection"));
        emit sourceChanged();
        rebuildRows();
        return;
    }
    const bool wasDirty = dirty();
    m_sourceName = item.value(QStringLiteral("name")).toString();
    updateEngineChains(item);
    if (!wasDirty)
        adoptEngineChains();
    emit sourceChanged();
    rebuildRows();
}

void FiltersBridge::onCollectionChanged()
{
    if (m_sourceId == 0)
        return;
    const QJsonObject item = sourceItem();
    if (item.isEmpty()) {
        m_sourceId = 0;
        m_sourceName.clear();
        m_videoChain = QJsonArray();
        m_audioChain = QJsonArray();
        m_engineVideo = QJsonArray();
        m_engineAudio = QJsonArray();
        m_rows.clear();
        m_errors.clear();
        m_warnings.clear();
        m_valid = true;
        m_status = QStringLiteral("the selected source was removed");
        m_lastError.clear();
        emit sourceChanged();
        emit chainChanged();
        return;
    }

    const QJsonArray oldVideo = m_engineVideo;
    const QJsonArray oldAudio = m_engineAudio;
    m_sourceName = item.value(QStringLiteral("name")).toString();
    updateEngineChains(item);
    // A local chain that matched the engine (no unapplied edit) follows the
    // collection; a dirty one wins until Revert/Apply. Matching uses float
    // precision because the engine widens its f32 parameters to f64.
    if (chainsEqual(m_videoChain, oldVideo))
        m_videoChain = m_engineVideo;
    if (chainsEqual(m_audioChain, oldAudio))
        m_audioChain = m_engineAudio;
    emit sourceChanged();
    rebuildRows();
}

void FiltersBridge::rebuildRows()
{
    QVariantList videoErrors;
    QVariantList videoWarnings;
    QVariantList audioErrors;
    QVariantList audioWarnings;
    bool videoOk = true;
    bool audioOk = true;
    validateInto(QStringLiteral("video"), m_videoChain, &videoErrors, &videoWarnings, &videoOk);
    validateInto(QStringLiteral("audio"), m_audioChain, &audioErrors, &audioWarnings, &audioOk);
    m_valid = videoOk && audioOk;

    if (m_media == QStringLiteral("video")) {
        m_errors = videoErrors;
        m_warnings = videoWarnings;
        if (!audioOk) {
            QVariantMap note;
            note[QStringLiteral("path")] = QString();
            note[QStringLiteral("code")] = QStringLiteral("other_media");
            note[QStringLiteral("row")] = -1;
            note[QStringLiteral("param")] = QString();
            note[QStringLiteral("message")] =
                QStringLiteral("The audio chain also has %1 error(s); switch to Audio to fix it.")
                    .arg(audioErrors.size());
            m_errors.append(note);
        }
    } else {
        m_errors = audioErrors;
        m_warnings = audioWarnings;
        if (!videoOk) {
            QVariantMap note;
            note[QStringLiteral("path")] = QString();
            note[QStringLiteral("code")] = QStringLiteral("other_media");
            note[QStringLiteral("row")] = -1;
            note[QStringLiteral("param")] = QString();
            note[QStringLiteral("message")] =
                QStringLiteral("The video chain also has %1 error(s); switch to Video to fix it.")
                    .arg(videoErrors.size());
            m_errors.append(note);
        }
    }

    m_rows = buildRows(m_media, currentChain(), m_errors);
    emit chainChanged();
}

bool FiltersBridge::validateInto(const QString &media, const QJsonArray &chain,
                                 QVariantList *errors, QVariantList *warnings, bool *ok) const
{
    errors->clear();
    warnings->clear();
    *ok = false;
    if (!available())
        return false;
    char *out = nullptr;
    const QByteArray mediaText = media.toUtf8();
    const QByteArray chainText = QJsonDocument(chain).toJson(QJsonDocument::Compact);
    const qint32 code = m_validate(mediaText.constData(), chainText.constData(), &out);
    if (code != FERROUS_FILTERS_OK || out == nullptr) {
        QVariantMap issue;
        issue[QStringLiteral("path")] = QString();
        issue[QStringLiteral("code")] = QStringLiteral("call");
        issue[QStringLiteral("row")] = -1;
        issue[QStringLiteral("param")] = QString();
        issue[QStringLiteral("message")] = takeLastError();
        errors->append(issue);
        if (out)
            m_stringFree(out);
        return false;
    }
    const QByteArray text(out);
    m_stringFree(out);
    const QJsonObject report = QJsonDocument::fromJson(text).object();
    *ok = report.value(QStringLiteral("ok")).toBool(false);
    const auto toList = [](const QJsonArray &array) {
        QVariantList list;
        for (const QJsonValue &value : array) {
            const QJsonObject issue = value.toObject();
            QVariantMap row;
            row[QStringLiteral("path")] = issue.value(QStringLiteral("path")).toString();
            row[QStringLiteral("code")] = issue.value(QStringLiteral("code")).toString();
            row[QStringLiteral("message")] = issue.value(QStringLiteral("message")).toString();
            row[QStringLiteral("row")] = -1;
            row[QStringLiteral("param")] = QString();
            list.append(row);
        }
        return list;
    };
    *errors = toList(report.value(QStringLiteral("errors")).toArray());
    *warnings = toList(report.value(QStringLiteral("warnings")).toArray());
    return true;
}

QVariantList FiltersBridge::buildErrors(const QString &media, const QJsonArray &chain,
                                        const QJsonArray &issues) const
{
    Q_UNUSED(media)
    Q_UNUSED(chain)
    QVariantList list;
    for (const QJsonValue &value : issues) {
        const QJsonObject issue = value.toObject();
        const QString path = issue.value(QStringLiteral("path")).toString();
        int rowIndex = -1;
        QString paramId;
        if (path.startsWith(QLatin1Char('['))) {
            const int close = path.indexOf(QLatin1Char(']'));
            if (close > 1) {
                rowIndex = path.mid(1, close - 1).toInt();
                QString rest = path.mid(close + 1);
                if (rest.startsWith(QLatin1Char('.')))
                    rest = rest.mid(1);
                const int bracket = rest.indexOf(QLatin1Char('['));
                if (bracket >= 0)
                    rest = rest.left(bracket);
                paramId = rest;
            }
        }
        QVariantMap entry;
        entry[QStringLiteral("path")] = path;
        entry[QStringLiteral("code")] = issue.value(QStringLiteral("code")).toString();
        entry[QStringLiteral("message")] = issue.value(QStringLiteral("message")).toString();
        entry[QStringLiteral("row")] = rowIndex;
        entry[QStringLiteral("param")] = paramId;
        list.append(entry);
    }
    return list;
}

QVariantMap FiltersBridge::paramData(const QJsonObject &param, const QJsonObject &entry,
                                     const QHash<QString, QString> &paramErrors) const
{
    const QString id = param.value(QStringLiteral("id")).toString();
    const QString kind = param.value(QStringLiteral("kind")).toString();
    QJsonValue value = entry.value(id);
    const bool set = !value.isUndefined();
    if (!set)
        value = param.value(QStringLiteral("default"));

    const QJsonValue minValue = param.value(QStringLiteral("min"));
    const QJsonValue maxValue = param.value(QStringLiteral("max"));
    const QJsonValue stepValue = param.value(QStringLiteral("step"));
    const double fallbackStep = kind == QStringLiteral("int") ? 1.0 : 0.01;
    double step = stepValue.isDouble() ? stepValue.toDouble() : fallbackStep;
    if (!(step > 0.0))
        step = fallbackStep;
    const double minimum = minValue.isDouble() ? minValue.toDouble() : -1000000.0;
    const double maximum = maxValue.isDouble() ? maxValue.toDouble() : 1000000.0;
    const QString unit = param.value(QStringLiteral("unit")).toString();

    QVariantMap row;
    row[QStringLiteral("id")] = id;
    row[QStringLiteral("label")] = param.value(QStringLiteral("label")).toString();
    row[QStringLiteral("help")] = param.value(QStringLiteral("help")).toString();
    row[QStringLiteral("kind")] = kind;
    row[QStringLiteral("min")] = minimum;
    row[QStringLiteral("max")] = maximum;
    row[QStringLiteral("hasMin")] = minValue.isDouble();
    row[QStringLiteral("hasMax")] = maxValue.isDouble();
    row[QStringLiteral("step")] = step;
    row[QStringLiteral("decimals")] =
        kind == QStringLiteral("int") ? 0 : decimalsFor(step);
    row[QStringLiteral("unit")] = unit;
    row[QStringLiteral("unitSuffix")] = unitSuffix(unit);
    row[QStringLiteral("default")] = param.value(QStringLiteral("default")).toVariant();
    row[QStringLiteral("value")] = value.toVariant();
    row[QStringLiteral("valueText")] = valueText(value);
    row[QStringLiteral("set")] = set;
    row[QStringLiteral("options")] = param.value(QStringLiteral("options")).toVariant();
    row[QStringLiteral("advanced")] = param.value(QStringLiteral("advanced")).toBool(false);
    row[QStringLiteral("required")] = param.value(QStringLiteral("required")).toBool(true);
    row[QStringLiteral("nonEmpty")] = param.value(QStringLiteral("non_empty")).toBool(false);
    row[QStringLiteral("maxLength")] = param.value(QStringLiteral("max_length")).toInt(0);
    row[QStringLiteral("error")] = paramErrors.value(id);
    if (kind == QStringLiteral("rgb")) {
        const QJsonArray channels = value.toArray();
        row[QStringLiteral("r")] = channels.at(0).toInt(0);
        row[QStringLiteral("g")] = channels.at(1).toInt(0);
        row[QStringLiteral("b")] = channels.at(2).toInt(0);
    }
    if (kind == QStringLiteral("color"))
        row[QStringLiteral("swatch")] = value.toString(QStringLiteral("#000000"));
    return row;
}

QVariantList FiltersBridge::buildRows(const QString &media, const QJsonArray &chain,
                                      const QVariantList &issues) const
{
    // Problems grouped per row/param, so a field can be marked inline.
    QHash<int, QHash<QString, QString>> paramErrors;
    QHash<int, QString> rowErrors;
    for (const QVariant &raw : issues) {
        const QVariantMap issue = raw.toMap();
        const int row = issue.value(QStringLiteral("row")).toInt();
        const QString param = issue.value(QStringLiteral("param")).toString();
        const QString message = issue.value(QStringLiteral("message")).toString();
        if (row < 0)
            continue;
        if (param.isEmpty()) {
            if (!rowErrors.contains(row))
                rowErrors.insert(row, message);
        } else if (!paramErrors[row].contains(param)) {
            paramErrors[row].insert(param, message);
        }
    }

    QHash<int, QJsonObject> described;
    if (m_describe) {
        char *out = nullptr;
        const QByteArray mediaText = media.toUtf8();
        const QByteArray chainText = QJsonDocument(chain).toJson(QJsonDocument::Compact);
        if (m_describe(mediaText.constData(), chainText.constData(), &out)
                == FERROUS_FILTERS_OK
            && out != nullptr) {
            const QByteArray text(out);
            m_stringFree(out);
            const QJsonArray rows =
                QJsonDocument::fromJson(text).object().value(QStringLiteral("rows")).toArray();
            for (const QJsonValue &value : rows) {
                const QJsonObject row = value.toObject();
                described.insert(row.value(QStringLiteral("index")).toInt(), row);
            }
        } else if (out) {
            m_stringFree(out);
        }
    }

    QVariantList rows;
    for (int index = 0; index < chain.size(); ++index) {
        const QJsonObject entry = chain.at(index).toObject();
        const QString id = entry.value(QStringLiteral("kind")).toString();
        const QJsonObject kind = kindEntry(media, id);
        const QJsonObject describe = described.value(index);

        QVariantList params;
        bool hasAdvanced = false;
        for (const QJsonValue &value : kind.value(QStringLiteral("params")).toArray()) {
            const QJsonObject param = value.toObject();
            if (param.value(QStringLiteral("advanced")).toBool(false))
                hasAdvanced = true;
            params.append(paramData(param, entry, paramErrors.value(index)));
        }

        QVariantMap row;
        row[QStringLiteral("index")] = index;
        row[QStringLiteral("id")] = id;
        row[QStringLiteral("label")] = describe.value(QStringLiteral("label")).toString(
            kind.value(QStringLiteral("label")).toString());
        row[QStringLiteral("category")] = kind.value(QStringLiteral("category")).toString();
        row[QStringLiteral("enabled")] = entry.value(QStringLiteral("enabled")).toBool(true);
        row[QStringLiteral("summary")] = describe.value(QStringLiteral("summary")).toString();
        row[QStringLiteral("incomplete")] =
            describe.value(QStringLiteral("incomplete")).toBool(false);
        row[QStringLiteral("valid")] = describe.value(QStringLiteral("valid")).toBool(true);
        row[QStringLiteral("error")] = rowErrors.value(index);
        row[QStringLiteral("describeError")] =
            describe.value(QStringLiteral("error")).toString();
        row[QStringLiteral("params")] = params;
        row[QStringLiteral("hasAdvanced")] = hasAdvanced;
        row[QStringLiteral("advancedOpen")] = m_advanced.contains(index);
        row[QStringLiteral("editable")] = !kindEntry(media, id).isEmpty();
        rows.append(row);
    }
    return rows;
}

bool FiltersBridge::applyLocal(const QString &what, qint32 code, char *out)
{
    if (out) {
        const QByteArray text(out);
        QString message;
        if (code == FERROUS_FILTERS_OK) {
            QJsonParseError error {};
            const QJsonDocument document = QJsonDocument::fromJson(text, &error);
            if (document.isArray()) {
                currentChain() = document.array();
                m_stringFree(out);
                rebuildRows();
                // FILTERS-AB: this is where an edit is **accepted** — the crate returned a chain
                // that parsed, the local chain now holds it and `dirty` compares it against the
                // engine. Every refused edit returns above with the chain unchanged, so it can
                // never bump the preview serial and can never make a stale picture look new.
                stagedChainChanged();
                return true;
            }
            message = QStringLiteral("the filter service returned an invalid chain: %1")
                          .arg(error.errorString());
        }
        m_stringFree(out);
        if (message.isEmpty())
            message = takeLastError();
        setStatus(what + QStringLiteral(" failed"), message);
        return false;
    }
    QString message = takeLastError();
    if (message.isEmpty())
        message = QStringLiteral("the filter service returned no chain");
    setStatus(what + QStringLiteral(" failed"), message);
    return false;
}

bool FiltersBridge::add(const QString &kindId)
{
    if (!hasSource()) {
        setStatus(QStringLiteral("select a source first"));
        return false;
    }
    if (kindEntry(m_media, kindId).isEmpty()) {
        setStatus(QStringLiteral("that filter is not available"),
                  QStringLiteral("'%1' is not an implemented %2 filter").arg(kindId, m_media));
        return false;
    }
    if (currentChain().size() >= m_maxChain) {
        setStatus(QStringLiteral("the chain is full"),
                  QStringLiteral("a chain holds at most %1 filters").arg(m_maxChain));
        return false;
    }
    const QJsonObject filter { { QStringLiteral("kind"), kindId } };
    const QByteArray filterText = QJsonDocument(filter).toJson(QJsonDocument::Compact);
    const QByteArray mediaText = m_media.toUtf8();
    const QByteArray chainText = QJsonDocument(currentChain()).toJson(QJsonDocument::Compact);
    char *out = nullptr;
    const qint32 code =
        m_add(mediaText.constData(), chainText.constData(), filterText.constData(), &out);
    const QString label = kindEntry(m_media, kindId)
                              .value(QStringLiteral("label"))
                              .toString(kindId);
    if (!applyLocal(QStringLiteral("add %1").arg(label), code, out))
        return false;
    setStatus(QStringLiteral("added %1").arg(label));
    return true;
}

bool FiltersBridge::remove(int index)
{
    if (!hasSource() || index < 0 || index >= currentChain().size()) {
        setStatus(QStringLiteral("remove failed"),
                  QStringLiteral("filter index %1 is outside the chain").arg(index));
        return false;
    }
    const QByteArray mediaText = m_media.toUtf8();
    const QByteArray chainText = QJsonDocument(currentChain()).toJson(QJsonDocument::Compact);
    char *out = nullptr;
    const qint32 code =
        m_remove(mediaText.constData(), chainText.constData(), quint32(index), &out);
    if (!applyLocal(QStringLiteral("remove filter %1").arg(index + 1), code, out))
        return false;
    m_advanced.clear();
    setStatus(QStringLiteral("removed filter %1").arg(index + 1));
    return true;
}

bool FiltersBridge::move(int from, int to)
{
    const int count = currentChain().size();
    if (!hasSource() || from < 0 || from >= count || to < 0 || to >= count) {
        setStatus(QStringLiteral("move failed"),
                  QStringLiteral("cannot move %1 to %2 in a %3-filter chain")
                      .arg(from)
                      .arg(to)
                      .arg(count));
        return false;
    }
    const QByteArray mediaText = m_media.toUtf8();
    const QByteArray chainText = QJsonDocument(currentChain()).toJson(QJsonDocument::Compact);
    char *out = nullptr;
    const qint32 code = m_move(mediaText.constData(), chainText.constData(), quint32(from),
                               quint32(to), &out);
    if (!applyLocal(QStringLiteral("move filter %1 -> %2").arg(from + 1).arg(to + 1), code, out))
        return false;
    m_advanced.clear();
    setStatus(QStringLiteral("moved filter %1 to %2").arg(from + 1).arg(to + 1));
    return true;
}

bool FiltersBridge::setEnabled(int index, bool enabled)
{
    if (!hasSource() || index < 0 || index >= currentChain().size()) {
        setStatus(QStringLiteral("toggle failed"),
                  QStringLiteral("filter index %1 is outside the chain").arg(index));
        return false;
    }
    const QByteArray mediaText = m_media.toUtf8();
    const QByteArray chainText = QJsonDocument(currentChain()).toJson(QJsonDocument::Compact);
    char *out = nullptr;
    const qint32 code = m_setEnabled(mediaText.constData(), chainText.constData(), quint32(index),
                                     enabled, &out);
    if (!applyLocal(QStringLiteral("filter %1 %2").arg(index + 1).arg(
                        enabled ? QStringLiteral("on") : QStringLiteral("off")),
                    code, out))
        return false;
    setStatus(QStringLiteral("filter %1 %2").arg(index + 1).arg(enabled
                                                                    ? QStringLiteral("enabled")
                                                                    : QStringLiteral("disabled")));
    return true;
}

bool FiltersBridge::setParam(int index, const QString &paramId, const QVariant &value)
{
    if (!hasSource() || index < 0 || index >= currentChain().size()) {
        setStatus(QStringLiteral("edit failed"),
                  QStringLiteral("filter index %1 is outside the chain").arg(index));
        return false;
    }
    const QJsonObject entry = currentChain().at(index).toObject();
    const QJsonObject kind = kindEntry(m_media, entry.value(QStringLiteral("kind")).toString());
    QJsonObject param;
    for (const QJsonValue &candidate : kind.value(QStringLiteral("params")).toArray()) {
        if (candidate.toObject().value(QStringLiteral("id")).toString() == paramId) {
            param = candidate.toObject();
            break;
        }
    }
    if (param.isEmpty()) {
        setStatus(QStringLiteral("edit failed"),
                  QStringLiteral("the filter has no setting '%1'").arg(paramId));
        return false;
    }

    const QString paramKind = param.value(QStringLiteral("kind")).toString();
    QVariant coerced = value;
    if (paramKind == QStringLiteral("int")) {
        bool ok = false;
        const double number = value.toDouble(&ok);
        if (!ok) {
            setStatus(QStringLiteral("edit failed"),
                      QStringLiteral("%1 must be a whole number").arg(paramId));
            return false;
        }
        coerced = qRound(number);
    } else if (paramKind == QStringLiteral("rgb")) {
        QVariantList channels = value.toList();
        QVariantList rounded;
        for (const QVariant &channel : channels) {
            bool ok = false;
            const double number = channel.toDouble(&ok);
            rounded.append(ok ? qRound(number) : 0);
        }
        if (rounded.size() != 3) {
            setStatus(QStringLiteral("edit failed"),
                      QStringLiteral("%1 needs three values").arg(paramId));
            return false;
        }
        coerced = rounded;
    } else if (paramKind == QStringLiteral("bool")) {
        coerced = value.toBool();
    } else if (paramKind == QStringLiteral("text") || paramKind == QStringLiteral("path")
               || paramKind == QStringLiteral("color")) {
        coerced = value.toString();
    }

    const QJsonObject patch { { paramId, QJsonValue::fromVariant(coerced) } };
    const QByteArray patchText = QJsonDocument(patch).toJson(QJsonDocument::Compact);
    const QByteArray mediaText = m_media.toUtf8();
    const QByteArray chainText = QJsonDocument(currentChain()).toJson(QJsonDocument::Compact);
    char *out = nullptr;
    const qint32 code = m_patch(mediaText.constData(), chainText.constData(), quint32(index),
                                patchText.constData(), &out);
    if (!applyLocal(QStringLiteral("set %1").arg(paramId), code, out))
        return false;
    setStatus(QStringLiteral("%1 %2 = %3")
                  .arg(kind.value(QStringLiteral("label")).toString())
                  .arg(param.value(QStringLiteral("label")).toString())
                  .arg(valueText(QJsonValue::fromVariant(coerced))));
    return true;
}

bool FiltersBridge::revert()
{
    if (!hasSource()) {
        setStatus(QStringLiteral("select a source first"));
        return false;
    }
    adoptEngineChains();
    m_advanced.clear();
    setStatus(QStringLiteral("reverted to the chain in the scene item"));
    rebuildRows();
    // The staged document changed (to the applied one): an accepted change like any other.
    stagedChainChanged();
    return true;
}

bool FiltersBridge::apply()
{
    if (!available()) {
        setStatus(QStringLiteral("apply failed"),
                  QStringLiteral("the filter service is not loaded"));
        return false;
    }
    if (!hasSource()) {
        setStatus(QStringLiteral("select a source first"));
        return false;
    }
    if (!dirty()) {
        setStatus(QStringLiteral("nothing to apply"));
        return false;
    }

    // Validate the WHOLE chain one more time; never write a partial chain.
    QVariantList videoErrors;
    QVariantList videoWarnings;
    QVariantList audioErrors;
    QVariantList audioWarnings;
    bool videoOk = true;
    bool audioOk = true;
    validateInto(QStringLiteral("video"), m_videoChain, &videoErrors, &videoWarnings, &videoOk);
    validateInto(QStringLiteral("audio"), m_audioChain, &audioErrors, &audioWarnings, &audioOk);
    if (!videoOk || !audioOk) {
        rebuildRows();
        setStatus(QStringLiteral("apply blocked: fix the validation errors"),
                  (videoOk ? audioErrors : videoErrors)
                      .value(0)
                      .toMap()
                      .value(QStringLiteral("message"))
                      .toString());
        return false;
    }

    QJsonObject item;
    item[QStringLiteral("video_filters")] = m_videoChain;
    item[QStringLiteral("audio_filters")] = m_audioChain;
    const QByteArray text = QJsonDocument(item).toJson(QJsonDocument::Compact);

    // One write with both chains; the FFI refreshes the collection on success.
    const bool accepted = m_engine && m_engine->updateSourceJson(m_sourceId,
                                                                 QString::fromUtf8(text));
    if (!accepted) {
        setStatus(QStringLiteral("apply failed"),
                  m_engine ? m_engine->lastError()
                           : QStringLiteral("the engine bridge is not available"));
        return false;
    }

    const QString engineStatus = m_engine ? m_engine->collectionStatus() : QString();
    if (engineStatus.contains(QStringLiteral("queued"))
        || engineStatus.contains(QStringLiteral("retrying"))) {
        setStatus(QStringLiteral("apply queued: %1").arg(engineStatus));
        return true;
    }

    // Confirm through the collection, not through the call's return code: the
    // FFI accepts unknown item keys silently. Numeric leaves are compared at
    // float precision (the engine stores f32 and widens to f64 on read back).
    if (!chainsEqual(m_videoChain, m_engineVideo)
        || !chainsEqual(m_audioChain, m_engineAudio)) {
        const QString message =
            QStringLiteral("ferrous_source_update_json accepted the item but the collection did "
                           "not keep video_filters/audio_filters. The loaded ferrous_ffi.dll may "
                           "predate filter persistence; nothing was saved and the local chain is "
                           "kept.");
        qWarning().noquote() << "[filters]" << message;
        setStatus(QStringLiteral("not saved: the collection kept the previous filter chains"),
                  message);
        return false;
    }

    // The write is confirmed: adopt the engine's exact document (f32-widened
    // numbers and all), so a later collection refresh compares clean.
    adoptEngineChains();
    m_advanced.clear();
    setStatus(QStringLiteral("applied %1 video · %2 audio filter(s)")
                  .arg(m_videoChain.size())
                  .arg(m_audioChain.size()));
    rebuildRows();
    // FILTERS-AB §4.3: Apply bumps the serial once more even when the plan is identical, so the
    // pane re-reads the applied document's picture instead of keeping the staged one. The engine's
    // memo serves the same slot for an equal plan, so nothing flickers.
    stagedChainChanged();
    return true;
}

void FiltersBridge::setAdvanced(int index, bool open)
{
    if (open)
        m_advanced.insert(index);
    else
        m_advanced.remove(index);
    rebuildRows();
}

void FiltersBridge::setAllAdvanced(bool open)
{
    if (!open) {
        m_advanced.clear();
    } else {
        for (int i = 0; i < currentChain().size(); ++i)
            m_advanced.insert(i);
    }
    rebuildRows();
}

bool FiltersBridge::refreshPresets()
{
    if (!available() || !m_presetsJson)
        return false;
    rebuildPresets();
    return true;
}

void FiltersBridge::rebuildPresets()
{
    m_presets.clear();
    m_allPresets.clear();
    if (!available() || !m_presetsJson)
        return;
    char *out = nullptr;
    const qint32 code = m_presetsJson(&out);
    if (code != FERROUS_FILTERS_OK || out == nullptr) {
        if (out)
            m_stringFree(out);
        return;
    }
    const QByteArray text(out);
    m_stringFree(out);
    for (const QJsonValue &value :
         QJsonDocument::fromJson(text).object().value(QStringLiteral("presets")).toArray()) {
        const QJsonObject preset = value.toObject();
        QVariantMap entry;
        const QString name = preset.value(QStringLiteral("name")).toString();
        const QString kind = preset.value(QStringLiteral("kind")).toString();
        const int count = preset.value(QStringLiteral("count")).toInt();
        entry[QStringLiteral("name")] = name;
        entry[QStringLiteral("kind")] = kind;
        entry[QStringLiteral("count")] = count;
        entry[QStringLiteral("created")] =
            preset.value(QStringLiteral("created_unix_secs")).toVariant();
        entry[QStringLiteral("label")] =
            QStringLiteral("%1 · %2 %3").arg(name).arg(count).arg(
                count == 1 ? QStringLiteral("filter") : QStringLiteral("filters"));
        m_allPresets.append(entry);
        if (kind == m_media)
            m_presets.append(entry);
    }
    emit presetsChanged();
}

bool FiltersBridge::savePreset(const QString &name)
{
    if (!available()) {
        setStatus(QStringLiteral("presets unavailable"),
                  QStringLiteral("the filter service is not loaded"));
        return false;
    }
    const QString clean = name.trimmed();
    if (clean.isEmpty()) {
        setStatus(QStringLiteral("name a preset first"),
                  QStringLiteral("a preset needs a name"));
        return false;
    }
    if (currentChain().isEmpty()) {
        setStatus(QStringLiteral("add a filter first"),
                  QStringLiteral("an empty chain cannot be saved as a preset"));
        return false;
    }
    const QByteArray nameText = clean.toUtf8();
    const QByteArray mediaText = m_media.toUtf8();
    const QByteArray chainText = QJsonDocument(currentChain()).toJson(QJsonDocument::Compact);
    const qint32 code =
        m_presetSave(nameText.constData(), mediaText.constData(), chainText.constData());
    if (code != FERROUS_FILTERS_OK) {
        QString message = takeLastError();
        if (code == FERROUS_FILTERS_E_EXISTS)
            message = QStringLiteral("a preset named '%1' already exists (names ignore case)")
                          .arg(clean);
        setStatus(QStringLiteral("save preset failed"), message);
        return false;
    }
    rebuildPresets();
    setStatus(QStringLiteral("saved preset '%1'").arg(clean));
    return true;
}

bool FiltersBridge::loadPreset(const QString &name)
{
    if (!available()) {
        setStatus(QStringLiteral("presets unavailable"),
                  QStringLiteral("the filter service is not loaded"));
        return false;
    }
    if (!hasSource()) {
        setStatus(QStringLiteral("select a source first"));
        return false;
    }
    const QByteArray nameText = name.toUtf8();
    char *out = nullptr;
    const qint32 code = m_presetLoad(nameText.constData(), &out);
    if (code != FERROUS_FILTERS_OK || out == nullptr) {
        if (out)
            m_stringFree(out);
        setStatus(QStringLiteral("load preset failed"), takeLastError());
        return false;
    }
    const QByteArray text(out);
    m_stringFree(out);
    const QJsonObject preset = QJsonDocument::fromJson(text).object();
    const QString kind = preset.value(QStringLiteral("kind")).toString();
    if (kind != m_media) {
        setStatus(QStringLiteral("preset loaded for another media"),
                  QStringLiteral("'%1' is an %2 chain; switch the panel to %2.")
                      .arg(name, kind));
        return false;
    }
    currentChain() = preset.value(QStringLiteral("filters")).toArray();
    m_advanced.clear();
    setStatus(QStringLiteral("loaded preset '%1' into the local chain; press Apply to use it")
                  .arg(name));
    rebuildRows();
    // A preset load replaces the staged chain: an accepted change to the compared document.
    stagedChainChanged();
    // A preset from another machine may point at a LUT that is not here. That
    // is a warning, not a refusal (validate stays authoritative).
    if (m_checkPaths) {
        char *check = nullptr;
        const QByteArray mediaText = m_media.toUtf8();
        const QByteArray chainText = QJsonDocument(currentChain()).toJson(QJsonDocument::Compact);
        if (m_checkPaths(mediaText.constData(), chainText.constData(), &check)
                == FERROUS_FILTERS_OK
            && check != nullptr) {
            const QByteArray checkText(check);
            m_stringFree(check);
            const QJsonArray errors =
                QJsonDocument::fromJson(checkText).object().value(QStringLiteral("errors")).toArray();
            for (const QJsonValue &value : errors) {
                const QJsonObject issue = value.toObject();
                if (issue.value(QStringLiteral("code")).toString() != QStringLiteral("missing_file"))
                    continue;
                QVariantMap row;
                row[QStringLiteral("path")] = issue.value(QStringLiteral("path")).toString();
                row[QStringLiteral("code")] = QStringLiteral("missing_file");
                row[QStringLiteral("message")] =
                    issue.value(QStringLiteral("message")).toString()
                    + QStringLiteral(" (preset)");
                row[QStringLiteral("row")] = -1;
                row[QStringLiteral("param")] = QString();
                m_warnings.append(row);
            }
            emit chainChanged();
        } else if (check) {
            m_stringFree(check);
        }
    }
    return true;
}

bool FiltersBridge::deletePreset(const QString &name)
{
    if (!available()) {
        setStatus(QStringLiteral("presets unavailable"),
                  QStringLiteral("the filter service is not loaded"));
        return false;
    }
    const QByteArray nameText = name.toUtf8();
    const qint32 code = m_presetDelete(nameText.constData());
    if (code != FERROUS_FILTERS_OK) {
        setStatus(QStringLiteral("delete preset failed"), takeLastError());
        return false;
    }
    rebuildPresets();
    setStatus(QStringLiteral("deleted preset '%1'").arg(name));
    return true;
}

bool FiltersBridge::importPreset(const QString &path)
{
    if (!available()) {
        setStatus(QStringLiteral("presets unavailable"),
                  QStringLiteral("the filter service is not loaded"));
        return false;
    }
    const QByteArray pathText = QDir::toNativeSeparators(path).toUtf8();
    char *out = nullptr;
    const qint32 code = m_presetImport(pathText.constData(), &out);
    if (code != FERROUS_FILTERS_OK || out == nullptr) {
        if (out)
            m_stringFree(out);
        setStatus(QStringLiteral("import preset failed"), takeLastError());
        return false;
    }
    const QByteArray text(out);
    m_stringFree(out);
    const QJsonArray names = QJsonDocument::fromJson(text).array();
    QStringList imported;
    for (const QJsonValue &value : names)
        imported << value.toString();
    rebuildPresets();
    setStatus(QStringLiteral("imported %1 preset(s): %2")
                  .arg(imported.size())
                  .arg(imported.join(QStringLiteral(", "))));
    return true;
}

bool FiltersBridge::exportPreset(const QString &path, const QString &name)
{
    if (!available()) {
        setStatus(QStringLiteral("presets unavailable"),
                  QStringLiteral("the filter service is not loaded"));
        return false;
    }
    if (name.isEmpty()) {
        setStatus(QStringLiteral("choose a preset to export"));
        return false;
    }
    const QByteArray pathText = QDir::toNativeSeparators(path).toUtf8();
    const QByteArray nameText = name.toUtf8();
    const qint32 code = m_presetExport(pathText.constData(), nameText.constData());
    if (code != FERROUS_FILTERS_OK) {
        setStatus(QStringLiteral("export preset failed"), takeLastError());
        return false;
    }
    setStatus(QStringLiteral("exported '%1' to %2").arg(name, QDir::toNativeSeparators(path)));
    return true;
}

QString FiltersBridge::report() const
{
    QJsonObject report;
    report[QStringLiteral("available")] = available();
    report[QStringLiteral("path")] = m_libraryPath;
    report[QStringLiteral("abi")] = m_abiVersionText;
    report[QStringLiteral("schema")] = m_schemaId;
    report[QStringLiteral("media")] = m_media;
    report[QStringLiteral("sourceId")] = static_cast<double>(m_sourceId);
    report[QStringLiteral("sourceName")] = m_sourceName;
    report[QStringLiteral("dirty")] = dirty();
    report[QStringLiteral("valid")] = m_valid;
    report[QStringLiteral("maxChain")] = m_maxChain;

    QJsonArray kindIds;
    for (const QVariant &value : kinds()) {
        const QVariantMap kind = value.toMap();
        kindIds.append(kind.value(QStringLiteral("id")).toString());
    }
    report[QStringLiteral("kinds")] = kindIds;

    QJsonArray plannedIds;
    for (const QVariant &value : planned()) {
        const QVariantMap kind = value.toMap();
        plannedIds.append(kind.value(QStringLiteral("id")).toString());
    }
    report[QStringLiteral("planned")] = plannedIds;

    QJsonArray rows;
    for (const QVariant &value : m_rows) {
        const QVariantMap row = value.toMap();
        QJsonObject entry;
        entry[QStringLiteral("index")] = row.value(QStringLiteral("index")).toInt();
        entry[QStringLiteral("id")] = row.value(QStringLiteral("id")).toString();
        entry[QStringLiteral("enabled")] = row.value(QStringLiteral("enabled")).toBool();
        entry[QStringLiteral("summary")] = row.value(QStringLiteral("summary")).toString();
        entry[QStringLiteral("incomplete")] = row.value(QStringLiteral("incomplete")).toBool();
        QJsonArray params;
        for (const QVariant &raw : row.value(QStringLiteral("params")).toList()) {
            const QVariantMap param = raw.toMap();
            QJsonObject p;
            p[QStringLiteral("id")] = param.value(QStringLiteral("id")).toString();
            p[QStringLiteral("kind")] = param.value(QStringLiteral("kind")).toString();
            p[QStringLiteral("value")] = QJsonValue::fromVariant(
                param.value(QStringLiteral("value")));
            p[QStringLiteral("error")] = param.value(QStringLiteral("error")).toString();
            params.append(p);
        }
        entry[QStringLiteral("params")] = params;
        rows.append(entry);
    }
    report[QStringLiteral("rows")] = rows;
    if (!m_errors.isEmpty()) {
        QJsonArray errors;
        for (const QVariant &value : m_errors)
            errors.append(QJsonObject::fromVariantMap(value.toMap()));
        report[QStringLiteral("errors")] = errors;
    }
    QJsonArray presets;
    for (const QVariant &value : m_presets)
        presets.append(value.toMap().value(QStringLiteral("name")).toString());
    report[QStringLiteral("presets")] = presets;
    report[QStringLiteral("status")] = m_status;
    report[QStringLiteral("lastError")] = m_lastError;

    // FILTERS-AB: the A/B request and the last status document, so one report() read tells the
    // verify case (and a support bundle) what the pane was told.
    QJsonObject preview;
    preview[QStringLiteral("requested")] = m_previewRequested;
    preview[QStringLiteral("paneVisible")] = m_previewPaneVisible;
    preview[QStringLiteral("polling")] = m_previewTimer.isActive();
    preview[QStringLiteral("active")] = m_previewActive;
    preview[QStringLiteral("stale")] = m_previewStale;
    preview[QStringLiteral("reason")] = m_previewReason;
    preview[QStringLiteral("side")] = m_previewSide;
    preview[QStringLiteral("serial")] = static_cast<double>(m_previewSerial);
    preview[QStringLiteral("editSerial")] = static_cast<double>(m_previewEditSerial);
    preview[QStringLiteral("itemId")] = static_cast<double>(m_previewItemId);
    preview[QStringLiteral("shownItemId")] = static_cast<double>(m_previewShownItemId);
    preview[QStringLiteral("lastCode")] = m_previewLastCode;
    preview[QStringLiteral("caption")] = filterPreviewCaption();
    preview[QStringLiteral("stateText")] = filterPreviewStateText();
    QJsonObject ring;
    ring[QStringLiteral("enabled")] = m_ringEnabled;
    ring[QStringLiteral("supported")] = m_ringSupported;
    ring[QStringLiteral("reason")] = m_ringReason;
    ring[QStringLiteral("generation")] = static_cast<double>(m_ringGeneration);
    ring[QStringLiteral("serial")] = static_cast<double>(m_ringSerial);
    ring[QStringLiteral("consumers")] = m_ringConsumers;
    ring[QStringLiteral("width")] = m_ringWidth;
    ring[QStringLiteral("height")] = m_ringHeight;
    preview[QStringLiteral("ring")] = ring;
    report[QStringLiteral("filterPreview")] = preview;
    return QString::fromUtf8(QJsonDocument(report).toJson(QJsonDocument::Compact));
}

// ---------------------------------------------------------------------------------------------
// FILTERS-AB: the before/after request and its status (docs/wip/ui-parity/FILTERS-AB.md §10)
// ---------------------------------------------------------------------------------------------

void FiltersBridge::resolvePreviewFfi()
{
    if (m_previewResolved || m_engine == nullptr)
        return;
    // The engine DLL is loaded by EngineBridge with PreventUnloadHint; reopening the same path only
    // bumps its refcount, so this can never unload the module the engine runs in (the same rule
    // MixerBridge's extras follow).
    const QString path = m_engine->libraryPath();
    if (path.isEmpty())
        return;
    if (m_previewLibrary == nullptr) {
        auto *library = new QLibrary(path, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        m_previewLibrary = library;
    }
    m_previewSet = resolveAs<PreviewSetFn>(m_previewLibrary, "ferrous_engine_filter_preview_set");
    m_previewStatusFn =
        resolveAs<PreviewStatusFn>(m_previewLibrary, "ferrous_engine_filter_preview_status");
    m_previewStringFree = resolveAs<PreviewStringFreeFn>(m_previewLibrary, "ferrous_string_free");
    m_previewLastError =
        resolveAs<PreviewLastErrorFn>(m_previewLibrary, "ferrous_engine_last_error");
    m_previewResolved = true;
    qInfo().noquote() << "[filters] A/B preview FFI:"
                      << (m_previewSet != nullptr && m_previewStatusFn != nullptr ? "present"
                                                                                  : "missing")
                      << "|" << shortPath(path);
}

bool FiltersBridge::previewFfiReady() const
{
    return m_previewResolved && m_previewSet != nullptr && m_previewStatusFn != nullptr
        && m_previewStringFree != nullptr && m_engine != nullptr && m_engine->running();
}

QString FiltersBridge::previewEngineError() const
{
    if (m_previewLastError == nullptr || m_previewStringFree == nullptr || m_engine == nullptr)
        return QString();
    char *out = nullptr;
    // `ferrous_engine_last_error` answers 1 with a string when the handle has one.
    if (m_previewLastError(m_engine->audioHandle(), &out) != 1 || out == nullptr) {
        if (out != nullptr)
            m_previewStringFree(out);
        return QString();
    }
    const QString message = clip(QString::fromUtf8(out));
    m_previewStringFree(out);
    return message;
}

void FiltersBridge::stagedChainChanged()
{
    // Only the video chain is compared: an audio edit must not force a picture. The counter is the
    // *accepted*-edit serial FILTERS-AB's memo keys on; every call site is a path where the crate
    // returned a chain (applyLocal), or where the staged document was replaced (Apply, Revert,
    // preset load). A refused edit never reaches here.
    if (m_media != QStringLiteral("video"))
        return;
    ++m_previewEditSerial;
    emit filterPreviewChanged();
    if (!m_previewRequested || m_previewItemId != m_sourceId)
        return;
    // Live comparison: follow the edit. The engine coalesces this to one update per 100 ms and the
    // status reports the serial it actually composed (§10.4), so this is a request, not a promise.
    setFilterPreview(m_sourceId, m_previewSide, m_previewEditSerial);
}

int FiltersBridge::setFilterPreview(qulonglong itemId, int side, qulonglong serial)
{
    if (itemId == 0)
        return clearFilterPreview();
    const auto refuse = [this](qint32 code, const QString &message) {
        m_previewLastCode = code;
        setStatus(QStringLiteral("compare failed"), message);
        emit filterPreviewChanged();
        return code;
    };
    if (side != 0 && side != 1)
        return refuse(FERROUS_E_INVALID,
                      QStringLiteral("the compared side must be 0 (original) or 1 (filtered)"));
    if (m_engine == nullptr || !m_engine->running())
        return refuse(FERROUS_E_NOT_RUNNING, QStringLiteral("the engine is not running"));
    resolvePreviewFfi();
    if (!previewFfiReady())
        return refuse(FERROUS_E_UNSUPPORTED,
                      QStringLiteral("the engine DLL has no filter-preview ABI (it predates "
                                     "FERROUS_ABI_VERSION 1.0.0)"));
    // The staged chain is the loaded source's: comparing some other id would send the wrong chain.
    if (!hasSource())
        return refuse(FERROUS_E_INVALID, QStringLiteral("select a source first"));
    if (itemId != m_sourceId)
        return refuse(FERROUS_E_INVALID,
                      QStringLiteral("the staged chain belongs to source %1, not %2")
                          .arg(m_sourceId)
                          .arg(itemId));

    // The serial never goes backwards: QML passes this bridge's counter, but a caller may pass a
    // smaller one and the engine's memo must still see a monotonic edit counter.
    const qulonglong edit = qMax(serial, m_previewEditSerial);
    m_previewEditSerial = edit;

    QJsonObject request;
    request[QStringLiteral("itemId")] = static_cast<double>(itemId);
    request[QStringLiteral("side")] = side;
    request[QStringLiteral("serial")] = static_cast<double>(edit);
    // The same chain schema `ferrous_source_update_json` takes under `video_filters` (§10.1): the
    // staged video chain verbatim. There is no second chain format.
    request[QStringLiteral("videoFilters")] = m_videoChain;
    const QByteArray text = QJsonDocument(request).toJson(QJsonDocument::Compact);
    const qint32 code = m_previewSet(m_engine->audioHandle(), text.constData());
    m_previewLastCode = code;
    if (code != FERROUS_OK) {
        // Nothing was accepted: the previous request (if any) stays live, exactly as the engine
        // leaves it. The message is the engine's own ("source id N was not found", the support
        // reason, ...).
        QString message = previewEngineError();
        if (message.isEmpty())
            message = EngineBridge::codeName(code);
        setStatus(QStringLiteral("compare failed"), message);
        emit filterPreviewChanged();
        return code;
    }

    m_previewRequested = true;
    m_previewItemId = itemId;
    m_previewSide = side;
    updatePreviewTimer();
    // One immediate read: the pane's status line does not wait a quarter of a second for it.
    pollFilterPreview();
    emit filterPreviewChanged();
    return code;
}

int FiltersBridge::clearFilterPreview()
{
    const bool wasRequested = m_previewRequested;
    m_previewRequested = false;
    m_previewItemId = 0;
    m_previewActive = false;
    m_previewStale = false;
    m_previewReason.clear();
    m_previewSerial = 0;
    updatePreviewTimer();

    qint32 code = FERROUS_OK;
    m_previewLastCode = code;
    resolvePreviewFfi();
    if (previewFfiReady()) {
        // The ABI's clear is a null document (§10.1). Sent even when the bridge believed nothing
        // was requested, so a request left by an earlier pane instance cannot survive.
        code = m_previewSet(m_engine->audioHandle(), nullptr);
        m_previewLastCode = code;
        if (code != FERROUS_OK) {
            QString message = previewEngineError();
            if (message.isEmpty())
                message = EngineBridge::codeName(code);
            setStatus(QStringLiteral("compare failed"), message);
        }
    }
    if (wasRequested || code != FERROUS_OK)
        emit filterPreviewChanged();
    return code;
}

void FiltersBridge::setPreviewPaneVisible(bool visible)
{
    if (visible == m_previewPaneVisible)
        return;
    m_previewPaneVisible = visible;
    if (!visible && m_previewRequested) {
        // FILTERS-AB §4.5: an off-screen pane drops its picture, and the engine must not compose
        // for nobody. The QML withdraws on close too; doing it here as well makes the demand rule
        // a property of the bridge rather than a promise about one panel.
        clearFilterPreview();
    }
    updatePreviewTimer();
    emit filterPreviewChanged();
}

void FiltersBridge::updatePreviewTimer()
{
    // 4 Hz, and only while there is a request on screen: no request, or a hidden pane, means no
    // timer at all (the design's "idle stays idle" demand rule).
    if (m_previewRequested && m_previewPaneVisible)
        m_previewTimer.start();
    else
        m_previewTimer.stop();
}

void FiltersBridge::pollFilterPreview()
{
    // The 4 Hz *timer* is gated on (request, pane visible) — see updatePreviewTimer — but an
    // explicit poll (a request's first read, the verify case) has nothing to gain from waiting.
    if (!m_previewRequested) {
        m_previewTimer.stop();
        return;
    }
    QString error;
    if (readPreviewStatus(&error))
        return;
    if (error.isEmpty())
        return;
    m_previewStale = true;
    m_previewReason = error;
    emit filterPreviewChanged();
    // A missing engine or export is not worth 4 Hz of failing calls: the next request re-arms it.
    m_previewTimer.stop();
}

bool FiltersBridge::readPreviewStatus(QString *error)
{
    resolvePreviewFfi();
    if (!previewFfiReady()) {
        if (error != nullptr)
            *error = QStringLiteral("the engine is not running");
        return false;
    }
    char *out = nullptr;
    const qint32 code = m_previewStatusFn(m_engine->audioHandle(), &out);
    if (code != FERROUS_OK || out == nullptr) {
        if (out != nullptr)
            m_previewStringFree(out);
        if (error != nullptr) {
            *error = previewEngineError();
            if (error->isEmpty())
                *error = EngineBridge::codeName(code);
        }
        return false;
    }
    const QByteArray text(out);
    m_previewStringFree(out);
    QJsonParseError parse {};
    const QJsonDocument document = QJsonDocument::fromJson(text, &parse);
    if (!document.isObject()) {
        if (error != nullptr)
            *error = QStringLiteral("the filter-preview status is not JSON: %1")
                         .arg(parse.errorString());
        return false;
    }
    applyPreviewStatus(document.object());
    return true;
}

void FiltersBridge::applyPreviewStatus(const QJsonObject &status)
{
    // The status document (§10.2). Numbers arrive as JSON doubles; the ids/serials are reported
    // through qulonglong properties, so they are narrowed here once.
    const auto whole = [](const QJsonValue &value) {
        return value.isDouble() && value.toDouble() > 0.0
            ? static_cast<qulonglong>(value.toDouble())
            : 0ULL;
    };
    const qulonglong shownItem = whole(status.value(QStringLiteral("itemId")));
    const qulonglong serial = whole(status.value(QStringLiteral("serial")));
    const bool active = status.value(QStringLiteral("active")).toBool(false);
    const bool stale = status.value(QStringLiteral("stale")).toBool(false);
    const QString reason = status.value(QStringLiteral("reason")).toString();
    const QJsonObject target = status.value(QStringLiteral("target")).toObject();
    const bool ringEnabled = target.value(QStringLiteral("enabled")).toBool(false);
    const bool ringSupported = target.value(QStringLiteral("supported")).toBool(false);
    const QString ringReason = target.value(QStringLiteral("supportReason")).toString();
    const qulonglong generation = whole(target.value(QStringLiteral("generation")));
    const qulonglong ringSerial = whole(target.value(QStringLiteral("serial")));
    const int consumers = target.value(QStringLiteral("consumers")).toInt(0);
    const int width = target.value(QStringLiteral("width")).toInt(0);
    const int height = target.value(QStringLiteral("height")).toInt(0);

    const bool changed = shownItem != m_previewShownItemId || serial != m_previewSerial
        || active != m_previewActive || stale != m_previewStale || reason != m_previewReason
        || ringEnabled != m_ringEnabled || ringSupported != m_ringSupported
        || ringReason != m_ringReason || generation != m_ringGeneration
        || ringSerial != m_ringSerial || consumers != m_ringConsumers || width != m_ringWidth
        || height != m_ringHeight;
    m_previewShownItemId = shownItem;
    m_previewSerial = serial;
    m_previewActive = active;
    m_previewStale = stale;
    m_previewReason = reason;
    m_ringEnabled = ringEnabled;
    m_ringSupported = ringSupported;
    m_ringReason = ringReason;
    m_ringGeneration = generation;
    m_ringSerial = ringSerial;
    m_ringConsumers = consumers;
    m_ringWidth = width;
    m_ringHeight = height;
    if (changed)
        emit filterPreviewChanged();
}

QString FiltersBridge::filterPreviewCaption() const
{
    // FILTERS-AB §4.1: one caption naming the picture on screen, never two labels at once.
    if (m_previewSide == 0) {
        const QString source = m_sourceName.isEmpty() ? tr("the selected source") : m_sourceName;
        return QStringLiteral("A · ORIGINAL — %1").arg(source);
    }
    int enabled = 0;
    for (const QJsonValue &value : m_videoChain) {
        if (value.toObject().value(QStringLiteral("enabled")).toBool(true))
            ++enabled;
    }
    // An all-disabled/all-identity chain is a real state: A and B are the same picture.
    if (enabled == 0)
        return QStringLiteral("B · FILTERED — no visible change");
    return QStringLiteral("B · FILTERED — %1")
        .arg(enabled == 1 ? tr("1 filter") : tr("%1 filters").arg(enabled));
}

QString FiltersBridge::filterPreviewStateText() const
{
    // The pane's one status line, in the order the design states it: a reason wins (the picture is
    // not the chain's result), then "live", then "not composed yet".
    if (!m_previewRequested)
        return tr("Comparison off");
    if (!m_previewReason.isEmpty())
        return m_previewReason;
    if (m_previewActive)
        return tr("Live comparison, edit %1").arg(m_previewSerial);
    return tr("Not composed yet");
}
