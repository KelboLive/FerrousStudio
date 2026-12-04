#include "verticalbridge.h"

#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonParseError>
#include <QSet>
#include <QtMath>

#include <algorithm>
#include <cmath>

namespace {

constexpr int kMaxMessage = 800;
constexpr int kMaxSizedItems = 512;
constexpr int kMaxCrop = 100000;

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

qulonglong idOf(const QJsonValue &value)
{
    return value.toVariant().toULongLong();
}

bool jsonEqual(const QJsonValue &a, const QJsonValue &b)
{
    return a == b;
}

double number(const QJsonObject &object, const char *key, double fallback)
{
    const QJsonValue value = object.value(QString::fromLatin1(key));
    return value.isDouble() ? value.toDouble() : fallback;
}

bool near(double a, double b, double tolerance)
{
    return std::abs(a - b) <= tolerance;
}

int greatestCommonDivisor(int a, int b)
{
    while (b != 0) {
        const int t = b;
        b = a % b;
        a = t;
    }
    return qMax(1, a);
}

} // namespace

VerticalBridge::VerticalBridge(EngineBridge *engine, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
{
    loadLibrary();
    if (m_engine) {
        connect(m_engine, &EngineBridge::collectionChanged, this,
                &VerticalBridge::onEngineCollectionChanged);
        connect(m_engine, &EngineBridge::statusChanged, this,
                &VerticalBridge::onEngineCollectionChanged);
    }
}

VerticalBridge::~VerticalBridge() = default;

bool VerticalBridge::available() const
{
    return m_abiOk && m_presetsFn != nullptr && m_defaultsFn != nullptr && m_validateFn != nullptr
        && m_planFn != nullptr && m_stringFree != nullptr && m_lastErrorFn != nullptr;
}

QString VerticalBridge::presetLabel() const
{
    for (const QVariant &value : m_presets) {
        const QVariantMap preset = value.toMap();
        if (preset.value(QStringLiteral("id")).toString() == m_presetId)
            return preset.value(QStringLiteral("label")).toString();
    }
    return m_presetId;
}

QString VerticalBridge::aspectText() const
{
    const int divisor = greatestCommonDivisor(m_canvasWidth, m_canvasHeight);
    return QStringLiteral("%1:%2").arg(m_canvasWidth / divisor).arg(m_canvasHeight / divisor);
}

QString VerticalBridge::safeAreaNote() const
{
    if (m_safeTop == 0 && m_safeBottom == 0)
        return QStringLiteral("No platform chrome on this aspect (the safe-area rule starts at "
                              "1.6× canvas height).");
    if (m_safeAreaRule.isEmpty())
        return QStringLiteral("Advisory: %1 px top, %2 px bottom.").arg(m_safeTop).arg(m_safeBottom);
    return QStringLiteral("Advisory: %1 px top, %2 px bottom. %3")
        .arg(m_safeTop)
        .arg(m_safeBottom)
        .arg(m_safeAreaRule);
}

bool VerticalBridge::canApply() const
{
    return available() && m_valid && m_dirty && m_sceneIndex >= 0;
}

void VerticalBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;

    const QByteArray envPath = qgetenv("FERROUS_VERTICAL_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_vertical_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_vertical_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_vertical_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_vertical_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_vertical_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[vertical] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_vertical_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-vertical-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[vertical] library not found; panel disabled";
        return;
    }

    m_abiVersion = resolveAs<AbiVersionFn>(m_library, "ferrous_vertical_abi_version");
    m_versionStringFn = resolveAs<VersionStringFn>(m_library, "ferrous_vertical_version_string");
    m_lastErrorFn = resolveAs<LastErrorFn>(m_library, "ferrous_vertical_last_error");
    m_stringFree = resolveAs<StringFreeFn>(m_library, "ferrous_vertical_string_free");
    m_presetsFn = resolveAs<PresetsFn>(m_library, "ferrous_vertical_presets_json");
    m_defaultsFn = resolveAs<DefaultsFn>(m_library, "ferrous_vertical_defaults_json");
    m_validateFn = resolveAs<ValidateFn>(m_library, "ferrous_vertical_validate_json");
    m_planFn = resolveAs<PlanFn>(m_library, "ferrous_vertical_plan_json");

    if (!m_abiVersion || !m_lastErrorFn || !m_stringFree) {
        m_detail = QStringLiteral("Vertical DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[vertical]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersion();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_VERTICAL_ABI_VERSION) {
        m_detail = QStringLiteral("Vertical ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_VERTICAL_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[vertical]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_presetsFn)
        missing << QStringLiteral("presets_json");
    if (!m_defaultsFn)
        missing << QStringLiteral("defaults_json");
    if (!m_validateFn)
        missing << QStringLiteral("validate_json");
    if (!m_planFn)
        missing << QStringLiteral("plan_json");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Vertical DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[vertical]" << m_detail;
        return;
    }

    m_abiOk = true;
    m_versionString = m_versionStringFn
        ? QString::fromUtf8(m_versionStringFn())
        : QStringLiteral("unknown");
    if (!adoptPresets()) {
        m_detail = QStringLiteral("Vertical DLL could not return the canvas presets: %1")
                       .arg(shortPath(m_libraryPath));
        m_abiOk = false;
        qWarning().noquote() << "[vertical]" << m_detail;
        return;
    }

    m_status = QStringLiteral("plan the vertical canvas when the engine is ready");
    qInfo().noquote() << "[vertical] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString << "| presets:"
                      << m_canvasPresets.size();
}

QString VerticalBridge::takeLastError() const
{
    if (m_lastErrorFn == nullptr)
        return QString();
    const char *message = m_lastErrorFn();
    return message != nullptr ? QString::fromUtf8(message) : QString();
}

void VerticalBridge::setStatus(const QString &status, const QString &error)
{
    m_status = status;
    m_lastError = clip(error);
    emit stateChanged();
}

void VerticalBridge::setApplyStatus(const QString &status)
{
    const QString next = clip(status);
    if (m_applyStatus == next)
        return;
    m_applyStatus = next;
    emit applyStatusChanged();
}

QString VerticalBridge::documentText(const QJsonObject &document) const
{
    return QString::fromUtf8(QJsonDocument(document).toJson(QJsonDocument::Compact));
}

bool VerticalBridge::callJson(const char *label,
                              const std::function<qint32(char **)> &call,
                              QJsonObject *out)
{
    char *raw = nullptr;
    const qint32 code = call(&raw);
    if (code != FERROUS_VERTICAL_OK || raw == nullptr) {
        const QString detail = takeLastError();
        if (raw != nullptr)
            m_stringFree(raw);
        setStatus(QStringLiteral("%1 failed (%2)").arg(QLatin1String(label)).arg(code), detail);
        qWarning().noquote() << "[vertical]" << label << "failed:" << code << detail;
        return false;
    }
    const QByteArray bytes(raw);
    m_stringFree(raw);

    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &error);
    if (error.error != QJsonParseError::NoError || !document.isObject()) {
        setStatus(QStringLiteral("%1 returned invalid JSON").arg(QLatin1String(label)),
                  error.errorString());
        return false;
    }
    if (out != nullptr)
        *out = document.object();
    return true;
}

bool VerticalBridge::adoptPresets()
{
    QJsonObject root;
    if (!callJson("presets_json", [this](char **out) { return m_presetsFn(out); }, &root))
        return false;

    m_safeAreaRule = root.value(QStringLiteral("safe_area_rule")).toString();
    m_presets.clear();
    m_canvasPresets.clear();
    m_presetSizes.clear();

    for (const QJsonValue &value : root.value(QStringLiteral("presets")).toArray()) {
        const QJsonObject preset = value.toObject();
        const QJsonObject safe = preset.value(QStringLiteral("safe_area")).toObject();
        const QString id = preset.value(QStringLiteral("id")).toString();
        const int width = preset.value(QStringLiteral("width")).toInt();
        const int height = preset.value(QStringLiteral("height")).toInt();
        if (id.isEmpty() || width <= 0 || height <= 0)
            continue;

        QVariantMap row;
        row.insert(QStringLiteral("id"), id);
        row.insert(QStringLiteral("label"), preset.value(QStringLiteral("label")).toString());
        row.insert(QStringLiteral("width"), width);
        row.insert(QStringLiteral("height"), height);
        row.insert(QStringLiteral("aspect"), preset.value(QStringLiteral("aspect")).toString());
        row.insert(QStringLiteral("safeTop"), safe.value(QStringLiteral("top")).toInt());
        row.insert(QStringLiteral("safeBottom"), safe.value(QStringLiteral("bottom")).toInt());
        row.insert(QStringLiteral("note"), preset.value(QStringLiteral("note")).toString());
        row.insert(QStringLiteral("custom"), preset.value(QStringLiteral("custom")).toBool(false));
        m_presets.append(row);
        m_presetSizes.insert(id, qMakePair(width, height));
        if (!row.value(QStringLiteral("custom")).toBool())
            m_canvasPresets.append(row);
    }

    emit presetsChanged();
    return !m_canvasPresets.isEmpty();
}

void VerticalBridge::readVideoSettings(const QJsonObject &collection)
{
    Q_UNUSED(collection)
    const QString text = m_engine ? m_engine->settingsJson() : QString();
    if (text.isEmpty())
        return;
    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(text.toUtf8(), &error);
    if (error.error != QJsonParseError::NoError || !document.isObject())
        return;
    const QJsonObject video = document.object().value(QStringLiteral("video")).toObject();
    const int baseWidth = video.value(QStringLiteral("base_width")).toInt(m_mainWidth);
    const int baseHeight = video.value(QStringLiteral("base_height")).toInt(m_mainHeight);
    if (baseWidth >= 16 && baseHeight >= 16) {
        m_mainWidth = baseWidth;
        m_mainHeight = baseHeight;
    }

    if (m_canvasFromUser)
        return;
    const QJsonValue vertical = video.value(QStringLiteral("vertical"));
    if (vertical.isArray()) {
        const QJsonArray pair = vertical.toArray();
        if (pair.size() == 2) {
            const int width = pair.at(0).toInt();
            const int height = pair.at(1).toInt();
            if (width >= MIN_CANVAS && height >= MIN_CANVAS) {
                m_canvasWidth = qMin(width, MAX_CANVAS);
                m_canvasHeight = qMin(height, MAX_CANVAS);
                m_presetId = QStringLiteral("custom");
                for (auto it = m_presetSizes.constBegin(); it != m_presetSizes.constEnd(); ++it) {
                    if (it.value().first == m_canvasWidth && it.value().second == m_canvasHeight) {
                        m_presetId = it.key();
                        break;
                    }
                }
            }
        }
    }
}

bool VerticalBridge::readEngineScene()
{
    if (m_engine == nullptr) {
        setStatus(QStringLiteral("no engine bridge"));
        return false;
    }
    if (!m_engine->ready()) {
        setStatus(QStringLiteral("waiting for the engine"));
        return false;
    }
    const QString text = m_engine->collectionJson();
    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(text.toUtf8(), &error);
    if (error.error != QJsonParseError::NoError || !document.isObject()) {
        setStatus(QStringLiteral("the engine collection is not readable"),
                  error.errorString());
        return false;
    }
    const QJsonObject collection = document.object();
    const QJsonArray scenes = collection.value(QStringLiteral("scenes")).toArray();
    if (scenes.isEmpty()) {
        setStatus(QStringLiteral("the engine collection has no scene"));
        return false;
    }
    const int active = qBound(0, collection.value(QStringLiteral("current")).toInt(0),
                              scenes.size() - 1);
    m_sceneIndex = active;
    m_scene = scenes.at(active).toObject();
    m_sceneName = m_scene.value(QStringLiteral("name")).toString();

    m_itemNames.clear();
    m_itemKinds.clear();
    m_sizes = QJsonObject();
    int sized = 0;
    for (const QJsonValue &value : m_scene.value(QStringLiteral("items")).toArray()) {
        const QJsonObject item = value.toObject();
        const qulonglong id = idOf(item.value(QStringLiteral("id")));
        if (id == 0)
            continue;
        m_itemNames.insert(id, item.value(QStringLiteral("name")).toString());
        m_itemKinds.insert(id, item.value(QStringLiteral("source"))
                                    .toObject()
                                    .value(QStringLiteral("kind"))
                                    .toString());
        if (m_engine->ready() && sized < kMaxSizedItems) {
            const QJsonObject info =
                QJsonDocument::fromJson(m_engine->sourceInfo(id).toUtf8()).object();
            const int width = info.value(QStringLiteral("width")).toInt();
            const int height = info.value(QStringLiteral("height")).toInt();
            if (info.value(QStringLiteral("ok")).toBool() && width > 0 && height > 0) {
                m_sizes.insert(QString::number(id), QJsonArray { width, height });
                ++sized;
            }
        }
    }

    readVideoSettings(collection);
    return true;
}

QJsonObject VerticalBridge::sceneDocument(const QJsonArray &placements) const
{
    QJsonObject scene = m_scene;
    if (placements.isEmpty()) {
        scene.remove(QStringLiteral("vertical"));
    } else {
        scene.insert(QStringLiteral("vertical"), placements);
    }
    return QJsonObject {
        { QStringLiteral("scene"), scene },
        { QStringLiteral("main_canvas"), QJsonArray { m_mainWidth, m_mainHeight } },
        { QStringLiteral("sizes"), m_sizes },
        { QStringLiteral("mode"), m_mode },
    };
}

QJsonObject VerticalBridge::placementById(const QJsonArray &placements, qulonglong id) const
{
    for (const QJsonValue &value : placements) {
        const QJsonObject placement = value.toObject();
        if (idOf(placement.value(QStringLiteral("item_id"))) == id)
            return placement;
    }
    return {};
}

int VerticalBridge::placementIndex(qulonglong id) const
{
    for (int i = 0; i < m_placements.size(); ++i) {
        if (idOf(m_placements.at(i).toObject().value(QStringLiteral("item_id"))) == id)
            return i;
    }
    return -1;
}

bool VerticalBridge::recomputePlan()
{
    QJsonObject plan;
    const QJsonArray existing = m_scene.value(QStringLiteral("vertical")).toArray();
    const QByteArray envelope = documentText(sceneDocument(existing)).toUtf8();
    if (!callJson("plan_json",
                  [this, &envelope](char **out) {
                      return m_planFn(envelope.constData(), static_cast<quint32>(m_canvasWidth),
                                      static_cast<quint32>(m_canvasHeight), out);
                  },
                  &plan)) {
        return false;
    }

    m_planItems.clear();
    m_hiddenReasons.clear();
    m_planNotes.clear();
    m_skipped.clear();

    for (const QJsonValue &value : plan.value(QStringLiteral("items")).toArray()) {
        const QJsonObject item = value.toObject();
        const qulonglong id = idOf(item.value(QStringLiteral("item_id")));
        QVariantMap row;
        row.insert(QStringLiteral("name"), item.value(QStringLiteral("name")).toString());
        row.insert(QStringLiteral("role"), item.value(QStringLiteral("role")).toString());
        row.insert(QStringLiteral("origin"), item.value(QStringLiteral("origin")).toString());
        row.insert(QStringLiteral("behaviour"), item.value(QStringLiteral("behaviour")).toString());
        const QJsonArray size = item.value(QStringLiteral("size")).toArray();
        row.insert(QStringLiteral("hasSize"), size.size() == 2);
        row.insert(QStringLiteral("sourceWidth"), size.size() == 2 ? size.at(0).toInt() : 0);
        row.insert(QStringLiteral("sourceHeight"), size.size() == 2 ? size.at(1).toInt() : 0);
        row.insert(QStringLiteral("sizeBasis"),
                   item.value(QStringLiteral("size_basis")).toString());
        m_planItems.insert(id, row);
    }

    for (const QJsonValue &value : plan.value(QStringLiteral("hidden")).toArray()) {
        const QJsonObject hidden = value.toObject();
        m_hiddenReasons.insert(idOf(hidden.value(QStringLiteral("item_id"))),
                               hidden.value(QStringLiteral("reason")).toString());
    }

    for (const QJsonValue &value : plan.value(QStringLiteral("notes")).toArray()) {
        const QJsonObject note = value.toObject();
        QVariantMap row;
        row.insert(QStringLiteral("code"), note.value(QStringLiteral("code")).toString());
        row.insert(QStringLiteral("itemId"),
                   QVariant::fromValue<qulonglong>(idOf(note.value(QStringLiteral("item_id")))));
        row.insert(QStringLiteral("name"), note.value(QStringLiteral("name")).toString());
        row.insert(QStringLiteral("message"), note.value(QStringLiteral("message")).toString());
        m_planNotes.append(row);
    }

    for (const QJsonValue &value : plan.value(QStringLiteral("skipped")).toArray()) {
        const QJsonObject skipped = value.toObject();
        QVariantMap row;
        row.insert(QStringLiteral("itemId"),
                   QVariant::fromValue<qulonglong>(idOf(skipped.value(QStringLiteral("item_id")))));
        row.insert(QStringLiteral("name"), skipped.value(QStringLiteral("name")).toString());
        row.insert(QStringLiteral("reason"), skipped.value(QStringLiteral("reason")).toString());
        m_skipped.append(row);
    }

    // Merge: placements the scene already owns (only for items that still
    // exist), then the plan's suggestion for every item without one. Items are
    // written in scene order so the array is deterministic.
    QHash<qulonglong, QJsonObject> byId;
    for (const QJsonValue &value : existing) {
        const QJsonObject placement = value.toObject();
        const qulonglong id = idOf(placement.value(QStringLiteral("item_id")));
        if (id == 0 || !m_itemNames.contains(id) || byId.contains(id))
            continue;
        byId.insert(id, placement);
    }
    for (const QJsonValue &value : plan.value(QStringLiteral("placements")).toArray()) {
        const QJsonObject placement = value.toObject();
        const qulonglong id = idOf(placement.value(QStringLiteral("item_id")));
        if (id == 0 || byId.contains(id))
            continue;
        byId.insert(id, placement);
    }

    m_placements = QJsonArray();
    const QJsonArray items = m_scene.value(QStringLiteral("items")).toArray();
    for (const QJsonValue &value : items) {
        const qulonglong id = idOf(value.toObject().value(QStringLiteral("id")));
        const auto it = byId.constFind(id);
        if (it != byId.constEnd())
            m_placements.append(it.value());
    }
    for (auto it = byId.constBegin(); it != byId.constEnd(); ++it) {
        bool present = false;
        for (const QJsonValue &value : m_placements) {
            if (idOf(value.toObject().value(QStringLiteral("item_id"))) == it.key()) {
                present = true;
                break;
            }
        }
        if (!present)
            m_placements.append(it.value());
    }

    const QJsonObject safe = plan.value(QStringLiteral("safe_area")).toObject();
    m_safeTop = safe.value(QStringLiteral("top")).toInt();
    m_safeBottom = safe.value(QStringLiteral("bottom")).toInt();
    m_baseline = m_placements;
    setApplyStatus(QString());
    return true;
}

bool VerticalBridge::reload()
{
    if (m_reloading)
        return false;
    if (!available()) {
        setStatus(QStringLiteral("vertical FFI unavailable"),
                  m_detail.split(QLatin1Char('\n')).constFirst());
        return false;
    }
    if (m_engine == nullptr || !m_engine->ready()) {
        setStatus(QStringLiteral("waiting for the engine; the plan appears once it is ready"));
        return false;
    }

    m_reloading = true;
    const bool ok = readEngineScene() && recomputePlan();
    m_reloading = false;
    if (!ok)
        return false;

    refreshDerived();
    emit planChanged();
    emit canvasChanged();
    emit placementsChanged();
    emit validationChanged();
    setStatus(QStringLiteral("plan · %1 placement(s) · %2×%3 · %4")
                  .arg(m_placements.size())
                  .arg(m_canvasWidth)
                  .arg(m_canvasHeight)
                  .arg(m_mode));
    qInfo().noquote() << "[vertical] plan" << m_sceneName << "| placements:"
                      << m_placements.size() << "| canvas:" << m_canvasWidth << "x"
                      << m_canvasHeight << "| main:" << m_mainWidth << "x" << m_mainHeight
                      << "| mode:" << m_mode << "| dirty:" << m_dirty;
    return true;
}

bool VerticalBridge::applyDefaults(const QJsonObject &defaults)
{
    QHash<qulonglong, QJsonObject> byId;
    for (const QJsonValue &value : defaults.value(QStringLiteral("placements")).toArray()) {
        const QJsonObject placement = value.toObject();
        const qulonglong id = idOf(placement.value(QStringLiteral("item_id")));
        if (id != 0 && m_itemNames.contains(id))
            byId.insert(id, placement);
    }

    QJsonArray placements;
    const QJsonArray items = m_scene.value(QStringLiteral("items")).toArray();
    for (const QJsonValue &value : items) {
        const qulonglong id = idOf(value.toObject().value(QStringLiteral("id")));
        const auto it = byId.constFind(id);
        if (it != byId.constEnd())
            placements.append(it.value());
    }
    // Placements the defaults do not cover (no picture) keep their current one.
    for (const QJsonValue &value : m_placements) {
        const QJsonObject placement = value.toObject();
        const qulonglong id = idOf(placement.value(QStringLiteral("item_id")));
        if (!byId.contains(id))
            placements.append(placement);
    }

    if (placements == m_placements)
        return true;
    m_placements = placements;
    refreshDerived();
    emit placementsChanged();
    return true;
}

bool VerticalBridge::resetToMode()
{
    if (!available()) {
        setStatus(QStringLiteral("vertical FFI unavailable"));
        return false;
    }
    if (m_sceneIndex < 0 || m_scene.isEmpty()) {
        setStatus(QStringLiteral("no scene planned yet"));
        return false;
    }
    QJsonObject defaults;
    const QByteArray envelope = documentText(sceneDocument(QJsonArray())).toUtf8();
    const QByteArray mode = m_mode.toUtf8();
    if (!callJson("defaults_json",
                  [this, &envelope, &mode](char **out) {
                      return m_defaultsFn(envelope.constData(),
                                          static_cast<quint32>(m_canvasWidth),
                                          static_cast<quint32>(m_canvasHeight),
                                          mode.constData(), out);
                  },
                  &defaults)) {
        return false;
    }
    if (!applyDefaults(defaults)) {
        setStatus(QStringLiteral("the defaults are unchanged"));
        return false;
    }
    setStatus(QStringLiteral("reset to the %1 defaults · %2 placement(s)")
                  .arg(m_mode)
                  .arg(m_placements.size()));
    return true;
}

bool VerticalBridge::resetPlacement(qulonglong itemId)
{
    if (!available() || m_sceneIndex < 0) {
        setStatus(QStringLiteral("no plan to reset from"));
        return false;
    }
    QJsonObject defaults;
    const QByteArray envelope = documentText(sceneDocument(m_placements)).toUtf8();
    const QByteArray mode = m_mode.toUtf8();
    if (!callJson("defaults_json",
                  [this, &envelope, &mode](char **out) {
                      return m_defaultsFn(envelope.constData(),
                                          static_cast<quint32>(m_canvasWidth),
                                          static_cast<quint32>(m_canvasHeight),
                                          mode.constData(), out);
                  },
                  &defaults)) {
        return false;
    }
    const QJsonObject placement =
        placementById(defaults.value(QStringLiteral("placements")).toArray(), itemId);
    if (placement.isEmpty()) {
        setStatus(QStringLiteral("that source has no default placement (no picture)"));
        return false;
    }
    const int index = placementIndex(itemId);
    if (index < 0)
        return false;
    m_placements.replace(index, placement);
    refreshDerived();
    emit placementsChanged();
    setStatus(QStringLiteral("reset %1 to the %2 default")
                  .arg(m_itemNames.value(itemId), m_mode));
    return true;
}

bool VerticalBridge::setPreset(const QString &id)
{
    const auto it = m_presetSizes.constFind(id);
    if (it == m_presetSizes.constEnd()) {
        setStatus(QStringLiteral("unknown canvas preset '%1'").arg(id));
        return false;
    }
    if (m_canvasWidth == it.value().first && m_canvasHeight == it.value().second
        && m_presetId == id)
        return true;
    m_canvasFromUser = true;
    m_presetId = id;
    m_canvasWidth = it.value().first;
    m_canvasHeight = it.value().second;
    if (m_engine && m_engine->ready())
        readEngineScene();
    if (!recomputePlan())
        return false;
    refreshDerived();
    emit canvasChanged();
    emit planChanged();
    emit placementsChanged();
    emit validationChanged();
    setStatus(QStringLiteral("canvas %1 (%2×%3); placements re-planned")
                  .arg(id)
                  .arg(m_canvasWidth)
                  .arg(m_canvasHeight));
    qInfo().noquote() << "[vertical] preset" << id << "| canvas:" << m_canvasWidth << "x"
                      << m_canvasHeight << "| placements:" << m_placements.size();
    return true;
}

bool VerticalBridge::setCanvasSize(int width, int height)
{
    const int nextWidth = qBound(MIN_CANVAS, width, MAX_CANVAS) & ~1;
    const int nextHeight =
        qBound(MIN_CANVAS, height, MAX_CANVAS) & ~1;
    if (nextWidth == m_canvasWidth && nextHeight == m_canvasHeight)
        return true;
    m_canvasFromUser = true;
    m_canvasWidth = nextWidth;
    m_canvasHeight = nextHeight;
    m_presetId = QStringLiteral("custom");
    for (auto it = m_presetSizes.constBegin(); it != m_presetSizes.constEnd(); ++it) {
        if (it.value().first == m_canvasWidth && it.value().second == m_canvasHeight) {
            m_presetId = it.key();
            break;
        }
    }
    if (m_sceneIndex < 0 || m_scene.isEmpty()) {
        emit canvasChanged();
        return true;
    }
    if (m_engine && m_engine->ready())
        readEngineScene();
    if (!recomputePlan())
        return false;
    refreshDerived();
    emit canvasChanged();
    emit planChanged();
    emit placementsChanged();
    emit validationChanged();
    setStatus(QStringLiteral("canvas %1×%2; placements re-planned")
                  .arg(m_canvasWidth)
                  .arg(m_canvasHeight));
    return true;
}

void VerticalBridge::setMode(const QString &mode)
{
    const QString next = mode == QStringLiteral("fill")
            || mode == QStringLiteral("stretch") || mode == QStringLiteral("centre")
        ? mode
        : QStringLiteral("fit");
    if (next == m_mode)
        return;
    m_mode = next;
    if (m_sceneIndex >= 0 && !m_scene.isEmpty()) {
        if (m_engine && m_engine->ready())
            readEngineScene();
        if (recomputePlan()) {
            refreshDerived();
            emit planChanged();
            emit placementsChanged();
            emit validationChanged();
            setStatus(QStringLiteral("mode %1; placements re-planned").arg(m_mode));
        }
    }
    emit canvasChanged();
}

void VerticalBridge::setSafeAreaVisible(bool visible)
{
    if (m_safeAreaVisible == visible)
        return;
    m_safeAreaVisible = visible;
    emit safeAreaChanged();
}

bool VerticalBridge::patchTransform(qulonglong itemId,
                                    const std::function<void(QJsonObject &)> &patch)
{
    const int index = placementIndex(itemId);
    if (index < 0) {
        setStatus(QStringLiteral("source %1 has no vertical placement").arg(itemId));
        return false;
    }
    QJsonObject placement = m_placements.at(index).toObject();
    QJsonObject transform = placement.value(QStringLiteral("transform")).toObject();
    patch(transform);
    placement.insert(QStringLiteral("transform"), transform);
    m_placements.replace(index, placement);
    refreshDerived();
    emit placementsChanged();
    return true;
}

bool VerticalBridge::setPlacementPosition(qulonglong itemId, double x, double y)
{
    if (!std::isfinite(x) || !std::isfinite(y))
        return false;
    return patchTransform(itemId, [x, y](QJsonObject &transform) {
        transform.insert(QStringLiteral("x"), x);
        transform.insert(QStringLiteral("y"), y);
    });
}

bool VerticalBridge::setPlacementScale(qulonglong itemId, double scaleX, double scaleY)
{
    if (!std::isfinite(scaleX) || !std::isfinite(scaleY))
        return false;
    return patchTransform(itemId, [scaleX, scaleY](QJsonObject &transform) {
        transform.insert(QStringLiteral("scale_x"), scaleX);
        transform.insert(QStringLiteral("scale_y"), scaleY);
    });
}

bool VerticalBridge::setPlacementRotation(qulonglong itemId, double degrees)
{
    if (!std::isfinite(degrees))
        return false;
    return patchTransform(itemId, [degrees](QJsonObject &transform) {
        transform.insert(QStringLiteral("rotation"), degrees);
    });
}

bool VerticalBridge::setPlacementCrop(qulonglong itemId, int left, int top, int right, int bottom)
{
    return patchTransform(itemId, [left, top, right, bottom](QJsonObject &transform) {
        transform.insert(QStringLiteral("crop"),
                         QJsonArray { qBound(0, left, kMaxCrop), qBound(0, top, kMaxCrop),
                                      qBound(0, right, kMaxCrop), qBound(0, bottom, kMaxCrop) });
    });
}

bool VerticalBridge::setPlacementVisible(qulonglong itemId, bool visible)
{
    const int index = placementIndex(itemId);
    if (index < 0)
        return false;
    QJsonObject placement = m_placements.at(index).toObject();
    if (placement.value(QStringLiteral("visible")).toBool(true) == visible)
        return true;
    placement.insert(QStringLiteral("visible"), visible);
    m_placements.replace(index, placement);
    refreshDerived();
    emit placementsChanged();
    return true;
}

bool VerticalBridge::validateDocument()
{
    m_errors.clear();
    m_warnings.clear();
    m_valid = false;
    if (!available() || m_sceneIndex < 0) {
        emit validationChanged();
        return false;
    }

    QJsonObject result;
    const QByteArray envelope = documentText(sceneDocument(m_placements)).toUtf8();
    if (!callJson("validate_json",
                  [this, &envelope](char **out) {
                      return m_validateFn(envelope.constData(),
                                          static_cast<quint32>(m_canvasWidth),
                                          static_cast<quint32>(m_canvasHeight), out);
                  },
                  &result)) {
        emit validationChanged();
        return false;
    }

    for (const QJsonValue &value : result.value(QStringLiteral("errors")).toArray()) {
        const QJsonObject entry = value.toObject();
        QVariantMap row;
        row.insert(QStringLiteral("path"), entry.value(QStringLiteral("path")).toString());
        row.insert(QStringLiteral("code"), entry.value(QStringLiteral("code")).toString());
        row.insert(QStringLiteral("message"), entry.value(QStringLiteral("message")).toString());
        row.insert(QStringLiteral("source"), entry.value(QStringLiteral("source")).toString());
        m_errors.append(row);
    }
    for (const QJsonValue &value : result.value(QStringLiteral("warnings")).toArray()) {
        const QJsonObject entry = value.toObject();
        QVariantMap row;
        row.insert(QStringLiteral("path"), entry.value(QStringLiteral("path")).toString());
        row.insert(QStringLiteral("code"), entry.value(QStringLiteral("code")).toString());
        row.insert(QStringLiteral("message"), entry.value(QStringLiteral("message")).toString());
        row.insert(QStringLiteral("source"), entry.value(QStringLiteral("source")).toString());
        m_warnings.append(row);
    }
    m_valid = result.value(QStringLiteral("ok")).toBool(false);
    emit validationChanged();
    return m_valid;
}

QVariantMap VerticalBridge::rowFor(const QJsonObject &placement) const
{
    const qulonglong id = idOf(placement.value(QStringLiteral("item_id")));
    const QJsonObject transform = placement.value(QStringLiteral("transform")).toObject();
    const QJsonArray crop = transform.value(QStringLiteral("crop")).toArray();
    const QVariantMap planItem = m_planItems.value(id);

    const double x = number(transform, "x", 0.0);
    const double y = number(transform, "y", 0.0);
    const double scaleX = number(transform, "scale_x", 1.0);
    const double scaleY = number(transform, "scale_y", 1.0);
    const double rotation = number(transform, "rotation", 0.0);
    const double opacity = number(transform, "opacity", 1.0);

    const int cropLeft = crop.size() == 4 ? crop.at(0).toInt() : 0;
    const int cropTop = crop.size() == 4 ? crop.at(1).toInt() : 0;
    const int cropRight = crop.size() == 4 ? crop.at(2).toInt() : 0;
    const int cropBottom = crop.size() == 4 ? crop.at(3).toInt() : 0;

    const bool hasSize = planItem.value(QStringLiteral("hasSize"), false).toBool();
    const int sourceWidth = planItem.value(QStringLiteral("sourceWidth")).toInt();
    const int sourceHeight = planItem.value(QStringLiteral("sourceHeight")).toInt();

    const double boxWidth =
        qMax(0, sourceWidth - cropLeft - cropRight) * scaleX;
    const double boxHeight =
        qMax(0, sourceHeight - cropTop - cropBottom) * scaleY;

    double aabbWidth = std::abs(boxWidth);
    double aabbHeight = std::abs(boxHeight);
    double centreX = x + boxWidth / 2.0;
    double centreY = y + boxHeight / 2.0;
    double fraction = 1.0;
    if (hasSize && aabbWidth > 0.0 && aabbHeight > 0.0) {
        const double radians = qDegreesToRadians(rotation);
        const double c = std::abs(std::cos(radians));
        const double s = std::abs(std::sin(radians));
        const double rotatedWidth = std::abs(boxWidth) * c + std::abs(boxHeight) * s;
        const double rotatedHeight = std::abs(boxWidth) * s + std::abs(boxHeight) * c;
        aabbWidth = rotatedWidth;
        aabbHeight = rotatedHeight;
        const double intersectX =
            qMax(0.0, qMin(centreX + aabbWidth / 2.0, double(m_canvasWidth))
                           - qMax(centreX - aabbWidth / 2.0, 0.0));
        const double intersectY =
            qMax(0.0, qMin(centreY + aabbHeight / 2.0, double(m_canvasHeight))
                           - qMax(centreY - aabbHeight / 2.0, 0.0));
        fraction = qBound(0.0, (intersectX * intersectY) / (aabbWidth * aabbHeight), 1.0);
    }

    const bool visible = placement.value(QStringLiteral("visible")).toBool(true);
    const QJsonObject baseline =
        placementById(m_baseline, id);
    const bool itemDirty = !jsonEqual(QJsonValue(placement), QJsonValue(baseline));

    QString hiddenReason = m_hiddenReasons.value(id);
    if (!visible)
        hiddenReason = QStringLiteral("hidden_by_placement");

    QVariantMap row;
    row.insert(QStringLiteral("itemId"), QVariant::fromValue<qulonglong>(id));
    row.insert(QStringLiteral("name"), m_itemNames.value(id));
    row.insert(QStringLiteral("kind"), m_itemKinds.value(id));
    row.insert(QStringLiteral("role"),
               planItem.value(QStringLiteral("role"),
                              QStringLiteral("unplaced")));
    row.insert(QStringLiteral("origin"),
               planItem.value(QStringLiteral("origin"), QStringLiteral("scene")));
    row.insert(QStringLiteral("behaviour"),
               planItem.value(QStringLiteral("behaviour"), QStringLiteral("existing")));
    row.insert(QStringLiteral("visible"), visible);
    row.insert(QStringLiteral("hasSize"), hasSize);
    row.insert(QStringLiteral("sourceWidth"), sourceWidth);
    row.insert(QStringLiteral("sourceHeight"), sourceHeight);
    row.insert(QStringLiteral("x"), x);
    row.insert(QStringLiteral("y"), y);
    row.insert(QStringLiteral("scaleX"), scaleX);
    row.insert(QStringLiteral("scaleY"), scaleY);
    row.insert(QStringLiteral("rotation"), rotation);
    row.insert(QStringLiteral("opacity"), opacity);
    row.insert(QStringLiteral("cropLeft"), cropLeft);
    row.insert(QStringLiteral("cropTop"), cropTop);
    row.insert(QStringLiteral("cropRight"), cropRight);
    row.insert(QStringLiteral("cropBottom"), cropBottom);
    row.insert(QStringLiteral("width"), qMax(0.0, qAbs(boxWidth)));
    row.insert(QStringLiteral("height"), qMax(0.0, qAbs(boxHeight)));
    row.insert(QStringLiteral("visibleFraction"), fraction);
    row.insert(QStringLiteral("offCanvas"), hasSize && visible && fraction <= 0.001);
    row.insert(QStringLiteral("hiddenReason"), hiddenReason);
    row.insert(QStringLiteral("dirty"), itemDirty);
    return row;
}

void VerticalBridge::rebuildRows()
{
    m_rows.clear();
    QHash<qulonglong, QJsonObject> byId;
    for (const QJsonValue &value : m_placements)
        byId.insert(idOf(value.toObject().value(QStringLiteral("item_id"))), value.toObject());

    const QJsonArray items = m_scene.value(QStringLiteral("items")).toArray();
    for (const QJsonValue &value : items) {
        const qulonglong id = idOf(value.toObject().value(QStringLiteral("id")));
        const auto it = byId.constFind(id);
        if (it != byId.constEnd()) {
            m_rows.append(rowFor(it.value()));
            byId.remove(id);
        }
    }
    for (auto it = byId.constBegin(); it != byId.constEnd(); ++it)
        m_rows.append(rowFor(it.value()));
}

void VerticalBridge::refreshDerived()
{
    validateDocument();
    rebuildRows();
    const bool wasDirty = m_dirty;
    m_dirty = QJsonDocument(m_placements).toJson(QJsonDocument::Compact)
        != QJsonDocument(m_baseline).toJson(QJsonDocument::Compact);
    if (m_dirty && !wasDirty)
        setApplyStatus(QString());
    if (wasDirty != m_dirty)
        emit placementsChanged();
    const QString error = m_errors.isEmpty()
        ? QString()
        : m_errors.value(0).toMap().value(QStringLiteral("message")).toString();
    m_status = QStringLiteral("%1 placement(s) · %2×%3 · %4 · %5 · %6 error(s), %7 warning(s)")
                   .arg(m_placements.size())
                   .arg(m_canvasWidth)
                   .arg(m_canvasHeight)
                   .arg(m_mode)
                   .arg(m_dirty ? QStringLiteral("dirty") : QStringLiteral("saved"))
                   .arg(m_errors.size())
                   .arg(m_warnings.size());
    m_lastError = error;
    emit stateChanged();
}

bool VerticalBridge::apply()
{
    setApplyStatus(QString());
    if (!available()) {
        setApplyStatus(QStringLiteral("apply failed: the vertical service is not loaded"));
        return false;
    }
    if (!m_valid) {
        setApplyStatus(QStringLiteral("apply blocked: fix the %1 validation error(s) first")
                           .arg(m_errors.size()));
        return false;
    }
    if (m_engine == nullptr || !m_engine->ready()) {
        setApplyStatus(QStringLiteral("apply failed: the engine is not ready"));
        return false;
    }
    if (m_sceneIndex < 0 || m_engine->activeScene() != m_sceneIndex) {
        setApplyStatus(QStringLiteral("apply failed: the active scene changed; reload first"));
        return false;
    }

    QJsonParseError parseError{};
    const QJsonDocument document =
        QJsonDocument::fromJson(m_engine->collectionJson().toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        setApplyStatus(QStringLiteral("apply failed: the collection is not readable"));
        return false;
    }
    QJsonObject collection = document.object();
    QJsonArray scenes = collection.value(QStringLiteral("scenes")).toArray();
    if (m_sceneIndex >= scenes.size()) {
        setApplyStatus(QStringLiteral("apply failed: the scene is no longer in the collection"));
        return false;
    }
    QJsonObject scene = scenes.at(m_sceneIndex).toObject();
    if (m_placements.isEmpty())
        scene.remove(QStringLiteral("vertical"));
    else
        scene.insert(QStringLiteral("vertical"), m_placements);
    scenes.replace(m_sceneIndex, scene);
    collection.insert(QStringLiteral("scenes"), scenes);

    const QString text = documentText(collection);
    if (!m_engine->setCollectionJson(text)) {
        setApplyStatus(QStringLiteral("apply failed: %1").arg(m_engine->lastError()));
        return false;
    }
    const QString engineStatus = m_engine->collectionStatus();
    if (engineStatus.contains(QStringLiteral("queued"))
        || engineStatus.contains(QStringLiteral("retrying"))) {
        setApplyStatus(QStringLiteral("apply queued: %1").arg(engineStatus));
        return true;
    }

    // Confirm through the collection the engine reads back. The FFI stores f32,
    // so numeric leaves are compared with a float-aware tolerance.
    const QJsonDocument persistedDocument =
        QJsonDocument::fromJson(m_engine->collectionJson().toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !persistedDocument.isObject()) {
        setApplyStatus(QStringLiteral("apply unconfirmed: the collection could not be re-read"));
        return false;
    }
    const QJsonArray persistedScenes =
        persistedDocument.object().value(QStringLiteral("scenes")).toArray();
    if (m_sceneIndex >= persistedScenes.size()) {
        setApplyStatus(QStringLiteral("apply unconfirmed: the scene vanished"));
        return false;
    }
    const QJsonArray persisted = persistedScenes.at(m_sceneIndex)
                                     .toObject()
                                     .value(QStringLiteral("vertical"))
                                     .toArray();

    QString mismatch;
    int matched = 0;
    for (const QJsonValue &value : m_placements) {
        const QJsonObject wanted = value.toObject();
        const qulonglong id = idOf(wanted.value(QStringLiteral("item_id")));
        const QJsonObject kept = placementById(persisted, id);
        if (kept.isEmpty()) {
            mismatch = QStringLiteral("item %1 disappeared from the scene").arg(id);
            break;
        }
        const bool visible = wanted.value(QStringLiteral("visible")).toBool(true);
        if (kept.value(QStringLiteral("visible")).toBool(true) != visible) {
            mismatch = QStringLiteral("item %1 visibility changed").arg(id);
            break;
        }
        const QJsonObject a = wanted.value(QStringLiteral("transform")).toObject();
        const QJsonObject b = kept.value(QStringLiteral("transform")).toObject();
        if (!near(number(a, "x", 0), number(b, "x", 0), 0.002)
            || !near(number(a, "y", 0), number(b, "y", 0), 0.002)
            || !near(number(a, "scale_x", 1), number(b, "scale_x", 1), 2e-6)
            || !near(number(a, "scale_y", 1), number(b, "scale_y", 1), 2e-6)
            || !near(number(a, "rotation", 0), number(b, "rotation", 0), 0.002)
            || !near(number(a, "opacity", 1), number(b, "opacity", 1), 1e-6)) {
            mismatch = QStringLiteral("item %1 numbers changed on the way back").arg(id);
            break;
        }
        if (a.value(QStringLiteral("crop")) != b.value(QStringLiteral("crop"))) {
            mismatch = QStringLiteral("item %1 crop changed on the way back").arg(id);
            break;
        }
        ++matched;
    }

    if (!mismatch.isEmpty() || matched != m_placements.size()) {
        const QString message =
            QStringLiteral("ferrous_engine_set_collection accepted the document but the "
                           "collection does not show the placements (%1). Nothing is reported "
                           "as saved; the local edits are kept.")
                .arg(mismatch.isEmpty()
                         ? QStringLiteral("%1 of %2 compared").arg(matched).arg(m_placements.size())
                         : mismatch);
        setApplyStatus(QStringLiteral("not saved: the collection kept the previous placements"));
        setStatus(QStringLiteral("apply not confirmed"), message);
        qWarning().noquote() << "[vertical]" << message;
        return false;
    }

    // Adopt the engine's exact document (f32-widened numbers and all) as the
    // new baseline so a later reload compares clean.
    m_placements = persisted;
    const QJsonArray items = m_scene.value(QStringLiteral("items")).toArray();
    QHash<qulonglong, QJsonObject> byId;
    for (const QJsonValue &value : m_placements)
        byId.insert(idOf(value.toObject().value(QStringLiteral("item_id"))), value.toObject());
    QJsonArray ordered;
    for (const QJsonValue &value : items) {
        const qulonglong id = idOf(value.toObject().value(QStringLiteral("id")));
        if (byId.contains(id))
            ordered.append(byId.take(id));
    }
    for (const QJsonObject &leftover : byId)
        ordered.append(leftover);
    m_placements = ordered;
    m_baseline = m_placements;
    refreshDerived();
    emit placementsChanged();
    emit validationChanged();

    setApplyStatus(QStringLiteral("applied %1 placement(s) to scene '%2'")
                       .arg(matched)
                       .arg(m_sceneName));
    qInfo().noquote() << "[vertical] applied" << matched << "placement(s) to"
                      << m_sceneName << "| placements:" << m_placements.size()
                      << "| dirty:" << m_dirty << "|" << engineStatus;
    return true;
}

QString VerticalBridge::placementJson(qulonglong itemId) const
{
    return documentText(placementById(m_placements, itemId));
}

QString VerticalBridge::persistedPlacementJson(qulonglong itemId) const
{
    if (m_engine == nullptr || m_sceneIndex < 0)
        return QString();
    QJsonParseError error{};
    const QJsonDocument document =
        QJsonDocument::fromJson(m_engine->collectionJson().toUtf8(), &error);
    if (error.error != QJsonParseError::NoError || !document.isObject())
        return QString();
    const QJsonArray scenes =
        document.object().value(QStringLiteral("scenes")).toArray();
    if (m_sceneIndex >= scenes.size())
        return QString();
    const QJsonArray placements = scenes.at(m_sceneIndex)
                                     .toObject()
                                     .value(QStringLiteral("vertical"))
                                     .toArray();
    const QJsonObject placement = placementById(placements, itemId);
    return placement.isEmpty() ? QString() : documentText(placement);
}

QString VerticalBridge::report() const
{
    QJsonObject object {
        { QStringLiteral("available"), available() },
        { QStringLiteral("abi"), m_abiVersionText },
        { QStringLiteral("version"), m_versionString },
        { QStringLiteral("presets"), m_canvasPresets.size() },
        { QStringLiteral("preset"), m_presetId },
        { QStringLiteral("canvas"), QJsonArray { m_canvasWidth, m_canvasHeight } },
        { QStringLiteral("main"), QJsonArray { m_mainWidth, m_mainHeight } },
        { QStringLiteral("safe_area"), QJsonArray { m_safeTop, m_safeBottom } },
        { QStringLiteral("mode"), m_mode },
        { QStringLiteral("scene"), m_sceneName },
        { QStringLiteral("sceneIndex"), m_sceneIndex },
        { QStringLiteral("placements"), m_placements.size() },
        { QStringLiteral("valid"), m_valid },
        { QStringLiteral("dirty"), m_dirty },
        { QStringLiteral("errors"), m_errors.size() },
        { QStringLiteral("warnings"), m_warnings.size() },
        { QStringLiteral("notes"), m_planNotes.size() },
        { QStringLiteral("skipped"), m_skipped.size() },
        { QStringLiteral("status"), m_status },
        { QStringLiteral("apply"), m_applyStatus },
    };
    return documentText(object);
}

void VerticalBridge::onEngineCollectionChanged()
{
    if (!available() || m_reloading || m_engine == nullptr || !m_engine->ready())
        return;
    if (m_sceneIndex < 0 || m_engine->activeScene() != m_sceneIndex)
        reload();
}
