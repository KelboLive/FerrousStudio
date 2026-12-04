#include "multiviewbridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QHash>
#include <QJsonDocument>
#include <QJsonParseError>
#include <QSet>
#include <QVector>

#include <algorithm>

namespace {

constexpr int kMaxProjectors = 16;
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

QJsonArray sortedTiles(const QJsonObject &config)
{
    QVector<QJsonObject> tiles;
    const QJsonArray array = config.value(QStringLiteral("tiles")).toArray();
    tiles.reserve(array.size());
    for (const QJsonValue &value : array)
        tiles.append(value.toObject());
    std::sort(tiles.begin(), tiles.end(), [](const QJsonObject &a, const QJsonObject &b) {
        return a.value(QStringLiteral("index")).toInt() < b.value(QStringLiteral("index")).toInt();
    });
    QJsonArray out;
    for (const QJsonObject &tile : tiles)
        out.append(tile);
    return out;
}

} // namespace

MultiviewBridge::MultiviewBridge(QObject *parent)
    : QObject(parent)
{
    loadLibrary();
}

MultiviewBridge::~MultiviewBridge() = default;

bool MultiviewBridge::available() const
{
    return m_abiOk && m_configFn != nullptr && m_validate != nullptr && m_geometry != nullptr
        && m_stringFree != nullptr && m_lastErrorFn != nullptr;
}

QString MultiviewBridge::configJson() const
{
    return configText(m_config);
}

bool MultiviewBridge::autoGrid() const
{
    return m_config.value(QStringLiteral("auto_grid")).toBool(true);
}

int MultiviewBridge::columns() const
{
    return m_config.value(QStringLiteral("columns")).toInt(0);
}

int MultiviewBridge::rows() const
{
    return m_config.value(QStringLiteral("rows")).toInt(0);
}

int MultiviewBridge::gapPx() const
{
    return m_config.value(QStringLiteral("gap_px")).toInt(4);
}

int MultiviewBridge::marginPx() const
{
    return m_config.value(QStringLiteral("margin_px")).toInt(8);
}

bool MultiviewBridge::labelsEnabled() const
{
    return m_config.value(QStringLiteral("labels"))
        .toObject()
        .value(QStringLiteral("enabled"))
        .toBool(true);
}

QString MultiviewBridge::labelPosition() const
{
    return m_config.value(QStringLiteral("labels"))
        .toObject()
        .value(QStringLiteral("position"))
        .toString(QStringLiteral("bottom-left"));
}

int MultiviewBridge::maxChars() const
{
    return m_config.value(QStringLiteral("labels"))
        .toObject()
        .value(QStringLiteral("max_chars"))
        .toInt(24);
}

bool MultiviewBridge::safeArea() const
{
    return m_config.value(QStringLiteral("safe_area")).toBool(false);
}

QString MultiviewBridge::background() const
{
    return m_config.value(QStringLiteral("background")).toString(QStringLiteral("#101014"));
}

int MultiviewBridge::tileCount() const
{
    return m_config.value(QStringLiteral("tiles")).toArray().size();
}

int MultiviewBridge::projectorCount() const
{
    return m_config.value(QStringLiteral("projectors")).toArray().size();
}

void MultiviewBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;

    const QByteArray envPath = qgetenv("FERROUS_MULTIVIEW_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_multiview_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_multiview_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_multiview_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_multiview_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_multiview_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[multiview] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_multiview_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-multiview-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[multiview] library not found; panel disabled";
        return;
    }

    m_abiVersion = resolveAs<AbiVersionFn>(m_library, "ferrous_multiview_abi_version");
    m_versionStringFn = resolveAs<VersionStringFn>(m_library, "ferrous_multiview_version_string");
    m_lastErrorFn = resolveAs<LastErrorFn>(m_library, "ferrous_multiview_last_error");
    m_stringFree = resolveAs<StringFreeFn>(m_library, "ferrous_multiview_string_free");
    m_configFn = resolveAs<ConfigJsonFn>(m_library, "ferrous_multiview_config_json");
    m_validate = resolveAs<ValidateFn>(m_library, "ferrous_multiview_validate_json");
    m_geometry = resolveAs<GeometryFn>(m_library, "ferrous_multiview_geometry_json");

    if (!m_abiVersion || !m_lastErrorFn || !m_stringFree) {
        m_detail = QStringLiteral("Multiview DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[multiview]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersion();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_MULTIVIEW_ABI_VERSION) {
        m_detail = QStringLiteral("Multiview ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_MULTIVIEW_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[multiview]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_configFn)
        missing << QStringLiteral("config_json");
    if (!m_validate)
        missing << QStringLiteral("validate_json");
    if (!m_geometry)
        missing << QStringLiteral("geometry_json");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Multiview DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[multiview]" << m_detail;
        return;
    }

    m_abiOk = true;
    if (!adoptDefaults()) {
        m_detail = QStringLiteral("Multiview DLL could not return a default config: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[multiview]" << m_detail;
        return;
    }

    m_versionString =
        m_versionStringFn ? QString::fromUtf8(m_versionStringFn()) : QStringLiteral("unknown");
    refresh();
    qInfo().noquote() << "[multiview] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString << "| defaults:"
                      << (m_valid ? "valid" : "INVALID") << "| tiles:" << tileCount()
                      << "| projectors:" << projectorCount();
}

bool MultiviewBridge::adoptDefaults()
{
    if (m_configFn == nullptr || m_stringFree == nullptr)
        return false;
    char *raw = nullptr;
    const qint32 code = m_configFn(&raw);
    if (code != FERROUS_MULTIVIEW_OK || raw == nullptr) {
        if (raw != nullptr)
            m_stringFree(raw);
        setLastError(QStringLiteral("config_json: %1 - %2")
                         .arg(code)
                         .arg(m_lastErrorFn ? QString::fromUtf8(m_lastErrorFn()) : QString()));
        return false;
    }
    const QByteArray bytes(raw);
    m_stringFree(raw);

    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &error);
    if (error.error != QJsonParseError::NoError || !document.isObject()) {
        setLastError(QStringLiteral("config_json parse error: %1").arg(error.errorString()));
        return false;
    }
    m_config = document.object();
    return true;
}

QString MultiviewBridge::configText(const QJsonObject &config) const
{
    return QString::fromUtf8(QJsonDocument(config).toJson(QJsonDocument::Compact));
}

QString MultiviewBridge::takeLastError() const
{
    if (m_lastErrorFn == nullptr)
        return QString();
    const char *message = m_lastErrorFn();
    return message != nullptr ? QString::fromUtf8(message) : QString();
}

void MultiviewBridge::setLastError(const QString &error)
{
    m_lastError = clip(error);
}

void MultiviewBridge::commit()
{
    // A successful edit supersedes a previously rejected document; the rejected
    // paths stay available only until the next commit.
    m_lastLoadErrors.clear();
    refresh();
    emit configChanged();
    emit stateChanged();
    emit geometryChanged();
}

bool MultiviewBridge::validateConfig(const QJsonObject &config, QVariantList *errors)
{
    if (m_validate == nullptr)
        return false;
    char *raw = nullptr;
    const QByteArray text = configText(config).toUtf8();
    const qint32 code = m_validate(text.constData(), &raw);
    if (code != FERROUS_MULTIVIEW_OK || raw == nullptr) {
        if (raw != nullptr)
            m_stringFree(raw);
        setLastError(QStringLiteral("validate_json: %1 - %2").arg(code).arg(takeLastError()));
        return false;
    }
    const QByteArray bytes(raw);
    m_stringFree(raw);

    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &error);
    if (error.error != QJsonParseError::NoError || !document.isObject()) {
        setLastError(QStringLiteral("validate_json parse error: %1").arg(error.errorString()));
        return false;
    }
    const QJsonObject root = document.object();
    if (errors != nullptr) {
        errors->clear();
        const QJsonArray array = root.value(QStringLiteral("errors")).toArray();
        for (const QJsonValue &value : array) {
            const QJsonObject entry = value.toObject();
            QVariantMap row;
            row.insert(QStringLiteral("path"), entry.value(QStringLiteral("path")).toString());
            row.insert(QStringLiteral("code"), entry.value(QStringLiteral("code")).toString());
            row.insert(QStringLiteral("message"), entry.value(QStringLiteral("message")).toString());
            errors->append(row);
        }
    }
    return root.value(QStringLiteral("ok")).toBool(false);
}

void MultiviewBridge::refresh()
{
    m_errors.clear();
    m_valid = false;
    m_lastError.clear();
    m_tiles.clear();
    m_emptyCells.clear();
    m_warnings.clear();
    m_grid.clear();
    m_safeRect.clear();
    m_projectors.clear();

    if (m_config.isEmpty() || !available()) {
        m_status = available() ? QStringLiteral("no config") : QStringLiteral("multiview FFI unavailable");
        return;
    }

    QVariantList errors;
    if (!validateConfig(m_config, &errors)) {
        m_errors = errors;
        m_status = QStringLiteral("config invalid · %1 error(s)").arg(m_errors.size());
        return;
    }

    m_valid = true;
    rebuildProjectors();
    recomputeGeometry();
    m_status = QStringLiteral("config valid · %1 tile(s) · %2 projector(s)")
                   .arg(m_tiles.size())
                   .arg(m_projectors.size());
}

QVariantMap MultiviewBridge::rectMap(const QJsonObject &rect) const
{
    QVariantMap map;
    map.insert(QStringLiteral("x"), rect.value(QStringLiteral("x")).toInt());
    map.insert(QStringLiteral("y"), rect.value(QStringLiteral("y")).toInt());
    map.insert(QStringLiteral("width"), rect.value(QStringLiteral("width")).toInt());
    map.insert(QStringLiteral("height"), rect.value(QStringLiteral("height")).toInt());
    return map;
}

void MultiviewBridge::recomputeGeometry()
{
    m_tiles.clear();
    m_emptyCells.clear();
    m_warnings.clear();
    m_grid.clear();
    m_safeRect.clear();

    if (!m_valid || m_geometry == nullptr)
        return;

    char *raw = nullptr;
    const QByteArray text = configText(m_config).toUtf8();
    const qint32 code = m_geometry(text.constData(),
                                   static_cast<quint32>(m_canvasWidth),
                                   static_cast<quint32>(m_canvasHeight), &raw);
    if (code != FERROUS_MULTIVIEW_OK || raw == nullptr) {
        if (raw != nullptr)
            m_stringFree(raw);
        setLastError(QStringLiteral("geometry_json: %1 - %2").arg(code).arg(takeLastError()));
        return;
    }
    const QByteArray bytes(raw);
    m_stringFree(raw);

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        setLastError(QStringLiteral("geometry_json parse error: %1").arg(parseError.errorString()));
        return;
    }
    const QJsonObject geometry = document.object();

    const QJsonObject grid = geometry.value(QStringLiteral("grid")).toObject();
    m_grid.insert(QStringLiteral("columns"), grid.value(QStringLiteral("columns")).toInt());
    m_grid.insert(QStringLiteral("rows"), grid.value(QStringLiteral("rows")).toInt());
    m_grid.insert(QStringLiteral("tileWidth"), grid.value(QStringLiteral("tile_width")).toInt());
    m_grid.insert(QStringLiteral("tileHeight"), grid.value(QStringLiteral("tile_height")).toInt());
    m_grid.insert(QStringLiteral("gap"), grid.value(QStringLiteral("gap")).toInt());
    m_grid.insert(QStringLiteral("margin"), grid.value(QStringLiteral("margin")).toInt());
    m_grid.insert(QStringLiteral("requestedGap"),
                  grid.value(QStringLiteral("requested_gap")).toInt());
    m_grid.insert(QStringLiteral("requestedMargin"),
                  grid.value(QStringLiteral("requested_margin")).toInt());
    m_grid.insert(QStringLiteral("auto"), grid.value(QStringLiteral("auto")).toBool());

    const QJsonObject safeArea = geometry.value(QStringLiteral("safe_area")).toObject();
    m_safeRect = rectMap(safeArea.value(QStringLiteral("rect")).toObject());

    const QJsonArray tiles = geometry.value(QStringLiteral("tiles")).toArray();
    QHash<int, QJsonObject> configuredTiles;
    for (const QJsonValue &value : m_config.value(QStringLiteral("tiles")).toArray()) {
        const QJsonObject tile = value.toObject();
        configuredTiles.insert(tile.value(QStringLiteral("index")).toInt(), tile);
    }
    m_tiles.reserve(tiles.size());
    for (const QJsonValue &value : tiles) {
        const QJsonObject tile = value.toObject();
        const QJsonObject source = tile.value(QStringLiteral("source_rect")).toObject();
        const QJsonObject dest = tile.value(QStringLiteral("dest_rect")).toObject();
        const QJsonObject uv = tile.value(QStringLiteral("uv")).toObject();
        const QJsonObject safe = tile.value(QStringLiteral("safe_rect")).toObject();
        const QJsonValue label = tile.value(QStringLiteral("label_rect"));

        QVariantMap row;
        row.insert(QStringLiteral("index"), tile.value(QStringLiteral("index")).toInt());
        row.insert(QStringLiteral("scene"), tile.value(QStringLiteral("scene")).toString());
        row.insert(QStringLiteral("labelOverride"),
                   configuredTiles.value(tile.value(QStringLiteral("index")).toInt())
                       .value(QStringLiteral("label_override"))
                       .toString());
        row.insert(QStringLiteral("fit"), tile.value(QStringLiteral("fit")).toString());
        row.insert(QStringLiteral("muted"), tile.value(QStringLiteral("muted")).toBool());        row.insert(QStringLiteral("x"), tile.value(QStringLiteral("x")).toInt());
        row.insert(QStringLiteral("y"), tile.value(QStringLiteral("y")).toInt());
        row.insert(QStringLiteral("width"), tile.value(QStringLiteral("width")).toInt());
        row.insert(QStringLiteral("height"), tile.value(QStringLiteral("height")).toInt());
        row.insert(QStringLiteral("sourceX"), source.value(QStringLiteral("x")).toInt());
        row.insert(QStringLiteral("sourceY"), source.value(QStringLiteral("y")).toInt());
        row.insert(QStringLiteral("sourceWidth"), source.value(QStringLiteral("width")).toInt());
        row.insert(QStringLiteral("sourceHeight"), source.value(QStringLiteral("height")).toInt());
        row.insert(QStringLiteral("destX"), dest.value(QStringLiteral("x")).toInt());
        row.insert(QStringLiteral("destY"), dest.value(QStringLiteral("y")).toInt());
        row.insert(QStringLiteral("destWidth"), dest.value(QStringLiteral("width")).toInt());
        row.insert(QStringLiteral("destHeight"), dest.value(QStringLiteral("height")).toInt());
        row.insert(QStringLiteral("u0"), uv.value(QStringLiteral("u0")).toDouble());
        row.insert(QStringLiteral("v0"), uv.value(QStringLiteral("v0")).toDouble());
        row.insert(QStringLiteral("u1"), uv.value(QStringLiteral("u1")).toDouble());
        row.insert(QStringLiteral("v1"), uv.value(QStringLiteral("v1")).toDouble());
        row.insert(QStringLiteral("safeX"), safe.value(QStringLiteral("x")).toInt());
        row.insert(QStringLiteral("safeY"), safe.value(QStringLiteral("y")).toInt());
        row.insert(QStringLiteral("safeWidth"), safe.value(QStringLiteral("width")).toInt());
        row.insert(QStringLiteral("safeHeight"), safe.value(QStringLiteral("height")).toInt());

        const bool hasLabel = label.isObject();
        row.insert(QStringLiteral("hasLabel"), hasLabel);
        row.insert(QStringLiteral("labelText"), tile.value(QStringLiteral("label_text")).toString());
        const QJsonObject labelRect = label.toObject();
        row.insert(QStringLiteral("labelX"), labelRect.value(QStringLiteral("x")).toInt());
        row.insert(QStringLiteral("labelY"), labelRect.value(QStringLiteral("y")).toInt());
        row.insert(QStringLiteral("labelWidth"),
                   labelRect.value(QStringLiteral("width")).toInt());
        row.insert(QStringLiteral("labelHeight"),
                   labelRect.value(QStringLiteral("height")).toInt());

        m_tiles.append(row);
    }

    const QJsonArray empty = geometry.value(QStringLiteral("empty_cells")).toArray();
    m_emptyCells.reserve(empty.size());
    for (const QJsonValue &value : empty) {
        const QJsonObject cell = value.toObject();
        QVariantMap row;
        row.insert(QStringLiteral("index"), cell.value(QStringLiteral("index")).toInt());
        row.insert(QStringLiteral("x"), cell.value(QStringLiteral("x")).toInt());
        row.insert(QStringLiteral("y"), cell.value(QStringLiteral("y")).toInt());
        row.insert(QStringLiteral("width"), cell.value(QStringLiteral("width")).toInt());
        row.insert(QStringLiteral("height"), cell.value(QStringLiteral("height")).toInt());
        m_emptyCells.append(row);
    }

    const QJsonArray warnings = geometry.value(QStringLiteral("warnings")).toArray();
    m_warnings.reserve(warnings.size());
    for (const QJsonValue &value : warnings) {
        const QJsonObject warning = value.toObject();
        QVariantMap row;
        row.insert(QStringLiteral("code"), warning.value(QStringLiteral("code")).toString());
        row.insert(QStringLiteral("message"), warning.value(QStringLiteral("message")).toString());
        m_warnings.append(row);
    }
}

void MultiviewBridge::rebuildProjectors()
{
    m_projectors.clear();
    const QJsonArray array = m_config.value(QStringLiteral("projectors")).toArray();
    m_projectors.reserve(array.size());
    for (const QJsonValue &value : array) {
        const QJsonObject projector = value.toObject();
        const QString target = projector.value(QStringLiteral("target")).toString();
        const bool fullscreen = projector.value(QStringLiteral("fullscreen")).toBool();
        const QJsonValue windowValue = projector.value(QStringLiteral("window"));

        QVariantMap row;
        row.insert(QStringLiteral("id"), projector.value(QStringLiteral("id")).toString());
        row.insert(QStringLiteral("target"), target);
        row.insert(QStringLiteral("targetLabel"),
                   target == QStringLiteral("scene")
                       ? QStringLiteral("Scene")
                       : target == QStringLiteral("multiview") ? QStringLiteral("Multiview")
                                                              : QStringLiteral("Program"));
        row.insert(QStringLiteral("scene"), projector.value(QStringLiteral("scene")).toString());
        row.insert(QStringLiteral("display"), projector.value(QStringLiteral("display")).toString());
        row.insert(QStringLiteral("fullscreen"), fullscreen);
        row.insert(QStringLiteral("hasWindow"), windowValue.isObject());

        int x = 0;
        int y = 0;
        int width = 0;
        int height = 0;
        if (windowValue.isObject()) {
            const QJsonObject window = windowValue.toObject();
            x = window.value(QStringLiteral("x")).toInt();
            y = window.value(QStringLiteral("y")).toInt();
            width = window.value(QStringLiteral("width")).toInt();
            height = window.value(QStringLiteral("height")).toInt();
        }
        row.insert(QStringLiteral("x"), x);
        row.insert(QStringLiteral("y"), y);
        row.insert(QStringLiteral("width"), width);
        row.insert(QStringLiteral("height"), height);

        QString summary;
        if (fullscreen)
            summary = QStringLiteral("fullscreen · default display");
        else if (windowValue.isObject())
            summary = QStringLiteral("%1×%2 at %3,%4").arg(width).arg(height).arg(x).arg(y);
        else
            summary = QStringLiteral("window chosen by the shell");
        row.insert(QStringLiteral("windowText"), summary);
        m_projectors.append(row);
    }
}

void MultiviewBridge::setCanvasSize(int width, int height)
{
    if (width < 64 || height < 36)
        return;
    const int clampedW = qBound(64, width, 16384);
    const int clampedH = qBound(36, height, 16384);
    if (clampedW == m_canvasWidth && clampedH == m_canvasHeight)
        return;
    m_canvasWidth = clampedW;
    m_canvasHeight = clampedH;
    recomputeGeometry();
    emit geometryChanged();
}

bool MultiviewBridge::loadConfigJson(const QString &json)
{
    m_lastLoadErrors.clear();
    m_lastError.clear();

    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &error);
    if (error.error != QJsonParseError::NoError || !document.isObject()) {
        QVariantMap row;
        row.insert(QStringLiteral("path"), QStringLiteral("$"));
        row.insert(QStringLiteral("code"), QStringLiteral("invalid_json"));
        row.insert(QStringLiteral("message"),
                   error.error != QJsonParseError::NoError
                       ? error.errorString()
                       : QStringLiteral("the document is not a JSON object"));
        m_lastLoadErrors.append(row);
        setLastError(QStringLiteral("rejected: $ %1").arg(row.value(QStringLiteral("message")).toString()));
        m_status = QStringLiteral("config rejected · 1 error");
        emit stateChanged();
        return false;
    }

    QVariantList errors;
    if (!validateConfig(document.object(), &errors)) {
        m_lastLoadErrors = errors;
        QStringList parts;
        for (const QVariant &value : errors) {
            const QVariantMap row = value.toMap();
            parts << QStringLiteral("%1: %2")
                         .arg(row.value(QStringLiteral("path")).toString(),
                              row.value(QStringLiteral("message")).toString());
        }
        setLastError(QStringLiteral("rejected: %1").arg(parts.join(QStringLiteral("; "))));
        m_status = QStringLiteral("config rejected · %1 error(s)").arg(errors.size());
        emit stateChanged();
        qWarning().noquote() << "[multiview] rejected config:" << m_lastError;
        return false;
    }

    m_config = document.object();
    commit();
    return true;
}

bool MultiviewBridge::reloadDefaults()
{
    if (!adoptDefaults()) {
        emit stateChanged();
        return false;
    }
    commit();
    return true;
}

void MultiviewBridge::setAutoGrid(bool enabled)
{
    if (autoGrid() == enabled)
        return;
    m_config.insert(QStringLiteral("auto_grid"), enabled);
    commit();
}

void MultiviewBridge::setColumns(int columns)
{
    const int clamped = qBound(0, columns, 6);
    if (this->columns() == clamped)
        return;
    m_config.insert(QStringLiteral("columns"), clamped);
    commit();
}

void MultiviewBridge::setRows(int rows)
{
    const int clamped = qBound(0, rows, 6);
    if (this->rows() == clamped)
        return;
    m_config.insert(QStringLiteral("rows"), clamped);
    commit();
}

void MultiviewBridge::setGapPx(int gap)
{
    const int clamped = qBound(0, gap, 64);
    if (gapPx() == clamped)
        return;
    m_config.insert(QStringLiteral("gap_px"), clamped);
    commit();
}

void MultiviewBridge::setMarginPx(int margin)
{
    const int clamped = qBound(0, margin, 256);
    if (marginPx() == clamped)
        return;
    m_config.insert(QStringLiteral("margin_px"), clamped);
    commit();
}

void MultiviewBridge::setLabelsEnabled(bool enabled)
{
    if (labelsEnabled() == enabled)
        return;
    QJsonObject labels = m_config.value(QStringLiteral("labels")).toObject();
    labels.insert(QStringLiteral("enabled"), enabled);
    m_config.insert(QStringLiteral("labels"), labels);
    commit();
}

void MultiviewBridge::setLabelPosition(const QString &position)
{
    static const QStringList positions = {
        QStringLiteral("top-left"),
        QStringLiteral("top-right"),
        QStringLiteral("bottom-left"),
        QStringLiteral("bottom-right"),
    };
    if (!positions.contains(position) || labelPosition() == position)
        return;
    QJsonObject labels = m_config.value(QStringLiteral("labels")).toObject();
    labels.insert(QStringLiteral("position"), position);
    m_config.insert(QStringLiteral("labels"), labels);
    commit();
}

void MultiviewBridge::setMaxChars(int chars)
{
    const int clamped = qBound(1, chars, 128);
    if (maxChars() == clamped)
        return;
    QJsonObject labels = m_config.value(QStringLiteral("labels")).toObject();
    labels.insert(QStringLiteral("max_chars"), clamped);
    m_config.insert(QStringLiteral("labels"), labels);
    commit();
}

void MultiviewBridge::setSafeArea(bool enabled)
{
    if (safeArea() == enabled)
        return;
    m_config.insert(QStringLiteral("safe_area"), enabled);
    commit();
}

QJsonObject MultiviewBridge::defaultTile(int index) const
{
    QJsonObject tile;
    tile.insert(QStringLiteral("index"), index);
    tile.insert(QStringLiteral("scene"), QStringLiteral("Scene %1").arg(index + 1));
    tile.insert(QStringLiteral("label_override"), QJsonValue::Null);
    tile.insert(QStringLiteral("fit"), QStringLiteral("contain"));
    tile.insert(QStringLiteral("muted"), false);
    return tile;
}

bool MultiviewBridge::setTileCount(int count)
{
    const int clamped = qBound(0, count, 36);
    if (tileCount() == clamped)
        return true;

    const QJsonArray old = sortedTiles(m_config);
    QJsonArray next;
    for (int i = 0; i < clamped; ++i) {
        QJsonObject tile = i < old.size() ? old.at(i).toObject() : defaultTile(i);
        tile.insert(QStringLiteral("index"), i);
        next.append(tile);
    }
    m_config.insert(QStringLiteral("tiles"), next);
    commit();
    return true;
}

bool MultiviewBridge::addTile(const QString &scene)
{
    if (tileCount() >= 36) {
        setLastError(QStringLiteral("a multiview grid holds at most 36 tiles"));
        emit stateChanged();
        return false;
    }
    int nextIndex = 0;
    QJsonArray tiles = m_config.value(QStringLiteral("tiles")).toArray();
    for (const QJsonValue &value : tiles)
        nextIndex = qMax(nextIndex, value.toObject().value(QStringLiteral("index")).toInt() + 1);
    if (nextIndex > 35) {
        setLastError(QStringLiteral("no free grid cell left (highest index 35)"));
        emit stateChanged();
        return false;
    }

    const QString name = scene.trimmed();
    QJsonObject tile = defaultTile(nextIndex);
    if (!name.isEmpty())
        tile.insert(QStringLiteral("scene"), name);
    tiles.append(tile);
    m_config.insert(QStringLiteral("tiles"), tiles);
    commit();
    return true;
}

bool MultiviewBridge::removeTileAt(int index)
{
    QJsonArray tiles = m_config.value(QStringLiteral("tiles")).toArray();
    int position = -1;
    for (int i = 0; i < tiles.size(); ++i) {
        if (tiles.at(i).toObject().value(QStringLiteral("index")).toInt() == index) {
            position = i;
            break;
        }
    }
    if (position < 0)
        return false;
    // Sparse indices are part of the contract (they leave empty cells), so
    // removing a tile leaves its cell empty instead of renumbering the rest.
    tiles.removeAt(position);
    m_config.insert(QStringLiteral("tiles"), tiles);
    commit();
    return true;
}

bool MultiviewBridge::patchTile(int index, const QString &label,
                                const std::function<void(QJsonObject &)> &patch)
{
    QJsonArray tiles = m_config.value(QStringLiteral("tiles")).toArray();
    int position = -1;
    for (int i = 0; i < tiles.size(); ++i) {
        if (tiles.at(i).toObject().value(QStringLiteral("index")).toInt() == index) {
            position = i;
            break;
        }
    }
    if (position < 0) {
        setLastError(QStringLiteral("%1: no tile %2").arg(label).arg(index));
        emit stateChanged();
        return false;
    }
    QJsonObject tile = tiles.at(position).toObject();
    patch(tile);
    tiles.replace(position, tile);
    m_config.insert(QStringLiteral("tiles"), tiles);
    commit();
    return true;
}

bool MultiviewBridge::setTileScene(int index, const QString &scene)
{
    const QString name = scene.trimmed();
    if (name.isEmpty()) {
        setLastError(QStringLiteral("tiles[%1].scene: a tile needs a scene").arg(index));
        emit stateChanged();
        return false;
    }
    return patchTile(index, QStringLiteral("tiles[%1].scene").arg(index),
                     [&name](QJsonObject &tile) {
                         tile.insert(QStringLiteral("scene"), name);
                     });
}

bool MultiviewBridge::setTileFit(int index, const QString &fit)
{
    static const QStringList fits = {
        QStringLiteral("contain"),
        QStringLiteral("cover"),
        QStringLiteral("stretch"),
    };
    if (!fits.contains(fit)) {
        setLastError(QStringLiteral("tiles[%1].fit: unknown fit '%2'").arg(index).arg(fit));
        emit stateChanged();
        return false;
    }
    return patchTile(index, QStringLiteral("tiles[%1].fit").arg(index),
                     [&fit](QJsonObject &tile) {
                         tile.insert(QStringLiteral("fit"), fit);
                     });
}

bool MultiviewBridge::setTileLabelOverride(int index, const QString &text)
{
    const QString label = text.trimmed();
    return patchTile(index, QStringLiteral("tiles[%1].label_override").arg(index),
                     [&label](QJsonObject &tile) {
                         if (label.isEmpty())
                             tile.insert(QStringLiteral("label_override"), QJsonValue::Null);
                         else
                             tile.insert(QStringLiteral("label_override"), label.left(128));
                     });
}

bool MultiviewBridge::setTileMuted(int index, bool muted)
{
    return patchTile(index, QStringLiteral("tiles[%1].muted").arg(index),
                     [muted](QJsonObject &tile) {
                         tile.insert(QStringLiteral("muted"), muted);
                     });
}

bool MultiviewBridge::addProjector()
{
    QJsonArray projectors = m_config.value(QStringLiteral("projectors")).toArray();
    if (projectors.size() >= kMaxProjectors) {
        setLastError(QStringLiteral("at most %1 projector targets").arg(kMaxProjectors));
        emit stateChanged();
        return false;
    }

    QSet<QString> ids;
    for (const QJsonValue &value : projectors)
        ids.insert(value.toObject().value(QStringLiteral("id")).toString());

    int number = projectors.size() + 1;
    QString id = QStringLiteral("projector-%1").arg(number);
    while (ids.contains(id))
        id = QStringLiteral("projector-%1").arg(++number);

    QJsonObject window;
    window.insert(QStringLiteral("x"), 100);
    window.insert(QStringLiteral("y"), 100);
    window.insert(QStringLiteral("width"), 640);
    window.insert(QStringLiteral("height"), 360);

    QJsonObject projector;
    projector.insert(QStringLiteral("id"), id);
    projector.insert(QStringLiteral("target"), QStringLiteral("program"));
    projector.insert(QStringLiteral("scene"), QJsonValue::Null);
    projector.insert(QStringLiteral("display"), QJsonValue::Null);
    projector.insert(QStringLiteral("fullscreen"), false);
    projector.insert(QStringLiteral("window"), window);
    projectors.append(projector);
    m_config.insert(QStringLiteral("projectors"), projectors);
    commit();
    return true;
}

bool MultiviewBridge::removeProjector(int index)
{
    QJsonArray projectors = m_config.value(QStringLiteral("projectors")).toArray();
    if (index < 0 || index >= projectors.size())
        return false;
    projectors.removeAt(index);
    m_config.insert(QStringLiteral("projectors"), projectors);
    commit();
    return true;
}

bool MultiviewBridge::patchProjector(int index, const QString &label,
                                     const std::function<void(QJsonObject &)> &patch)
{
    QJsonArray projectors = m_config.value(QStringLiteral("projectors")).toArray();
    if (index < 0 || index >= projectors.size()) {
        setLastError(QStringLiteral("%1: no projector %2").arg(label).arg(index));
        emit stateChanged();
        return false;
    }
    QJsonObject projector = projectors.at(index).toObject();
    patch(projector);
    projectors.replace(index, projector);
    m_config.insert(QStringLiteral("projectors"), projectors);
    commit();
    return true;
}

bool MultiviewBridge::setProjectorId(int index, const QString &id)
{
    const QString trimmed = id.trimmed();
    if (trimmed.isEmpty() || trimmed.size() > 64) {
        setLastError(QStringLiteral("projectors[%1].id: 1..64 characters required").arg(index));
        emit stateChanged();
        return false;
    }
    const QJsonArray projectors = m_config.value(QStringLiteral("projectors")).toArray();
    for (int i = 0; i < projectors.size(); ++i) {
        if (i != index && projectors.at(i).toObject().value(QStringLiteral("id")).toString()
                              == trimmed) {
            setLastError(QStringLiteral("projectors[%1].id: '%2' is already used").arg(index).arg(trimmed));
            emit stateChanged();
            return false;
        }
    }
    return patchProjector(index, QStringLiteral("projectors[%1].id").arg(index),
                          [&trimmed](QJsonObject &projector) {
                              projector.insert(QStringLiteral("id"), trimmed);
                          });
}

bool MultiviewBridge::setProjectorTarget(int index, const QString &target)
{
    static const QStringList targets = {
        QStringLiteral("scene"),
        QStringLiteral("program"),
        QStringLiteral("multiview"),
    };
    if (!targets.contains(target)) {
        setLastError(QStringLiteral("projectors[%1].target: unknown target '%2'").arg(index).arg(target));
        emit stateChanged();
        return false;
    }
    return patchProjector(index, QStringLiteral("projectors[%1].target").arg(index),
                          [&target](QJsonObject &projector) {
                              projector.insert(QStringLiteral("target"), target);
                              if (target == QStringLiteral("scene")) {
                                  const QString scene = projector.value(QStringLiteral("scene")).toString();
                                  if (scene.isEmpty())
                                      projector.insert(QStringLiteral("scene"),
                                                       QStringLiteral("Scene 1"));
                              }
                          });
}

bool MultiviewBridge::setProjectorScene(int index, const QString &scene)
{
    const QString name = scene.trimmed();
    if (name.isEmpty()) {
        setLastError(QStringLiteral("projectors[%1].scene: a scene projector needs a scene").arg(index));
        emit stateChanged();
        return false;
    }
    return patchProjector(index, QStringLiteral("projectors[%1].scene").arg(index),
                          [&name](QJsonObject &projector) {
                              projector.insert(QStringLiteral("scene"), name);
                          });
}

bool MultiviewBridge::setProjectorDisplay(int index, const QString &display)
{
    const QString trimmed = display.trimmed();
    return patchProjector(index, QStringLiteral("projectors[%1].display").arg(index),
                          [&trimmed](QJsonObject &projector) {
                              if (trimmed.isEmpty())
                                  projector.insert(QStringLiteral("display"), QJsonValue::Null);
                              else
                                  projector.insert(QStringLiteral("display"), trimmed);
                          });
}

bool MultiviewBridge::setProjectorFullscreen(int index, bool fullscreen)
{
    return patchProjector(index, QStringLiteral("projectors[%1].fullscreen").arg(index),
                          [fullscreen](QJsonObject &projector) {
                              projector.insert(QStringLiteral("fullscreen"), fullscreen);
                          });
}

bool MultiviewBridge::setProjectorX(int index, int x)
{
    const int clamped = qBound(-32768, x, 32768);
    return patchProjector(index, QStringLiteral("projectors[%1].window.x").arg(index),
                          [clamped](QJsonObject &projector) {
                              QJsonObject window = projector.value(QStringLiteral("window")).toObject();
                              if (window.isEmpty()) {
                                  window.insert(QStringLiteral("x"), 100);
                                  window.insert(QStringLiteral("y"), 100);
                                  window.insert(QStringLiteral("width"), 640);
                                  window.insert(QStringLiteral("height"), 360);
                              }
                              window.insert(QStringLiteral("x"), clamped);
                              projector.insert(QStringLiteral("window"), window);
                          });
}

bool MultiviewBridge::setProjectorY(int index, int y)
{
    const int clamped = qBound(-32768, y, 32768);
    return patchProjector(index, QStringLiteral("projectors[%1].window.y").arg(index),
                          [clamped](QJsonObject &projector) {
                              QJsonObject window = projector.value(QStringLiteral("window")).toObject();
                              if (window.isEmpty()) {
                                  window.insert(QStringLiteral("x"), 100);
                                  window.insert(QStringLiteral("y"), 100);
                                  window.insert(QStringLiteral("width"), 640);
                                  window.insert(QStringLiteral("height"), 360);
                              }
                              window.insert(QStringLiteral("y"), clamped);
                              projector.insert(QStringLiteral("window"), window);
                          });
}

bool MultiviewBridge::setProjectorWidth(int index, int width)
{
    const int clamped = qBound(160, width, 16384);
    return patchProjector(index, QStringLiteral("projectors[%1].window.width").arg(index),
                          [clamped](QJsonObject &projector) {
                              QJsonObject window = projector.value(QStringLiteral("window")).toObject();
                              if (window.isEmpty()) {
                                  window.insert(QStringLiteral("x"), 100);
                                  window.insert(QStringLiteral("y"), 100);
                                  window.insert(QStringLiteral("width"), 640);
                                  window.insert(QStringLiteral("height"), 360);
                              }
                              window.insert(QStringLiteral("width"), clamped);
                              projector.insert(QStringLiteral("window"), window);
                          });
}

bool MultiviewBridge::setProjectorHeight(int index, int height)
{
    const int clamped = qBound(90, height, 16384);
    return patchProjector(index, QStringLiteral("projectors[%1].window.height").arg(index),
                          [clamped](QJsonObject &projector) {
                              QJsonObject window = projector.value(QStringLiteral("window")).toObject();
                              if (window.isEmpty()) {
                                  window.insert(QStringLiteral("x"), 100);
                                  window.insert(QStringLiteral("y"), 100);
                                  window.insert(QStringLiteral("width"), 640);
                                  window.insert(QStringLiteral("height"), 360);
                              }
                              window.insert(QStringLiteral("height"), clamped);
                              projector.insert(QStringLiteral("window"), window);
                          });
}

QString MultiviewBridge::report() const
{
    QJsonObject report;
    report.insert(QStringLiteral("available"), available());
    report.insert(QStringLiteral("valid"), m_valid);
    report.insert(QStringLiteral("canvasWidth"), m_canvasWidth);
    report.insert(QStringLiteral("canvasHeight"), m_canvasHeight);
    report.insert(QStringLiteral("tiles"), m_tiles.size());
    report.insert(QStringLiteral("projectors"), m_projectors.size());
    report.insert(QStringLiteral("errors"), m_errors.size());
    report.insert(QStringLiteral("warnings"), m_warnings.size());
    report.insert(QStringLiteral("emptyCells"), m_emptyCells.size());
    report.insert(QStringLiteral("autoGrid"), autoGrid());
    report.insert(QStringLiteral("configuredColumns"), columns());
    report.insert(QStringLiteral("configuredRows"), rows());

    QJsonObject grid;
    for (auto it = m_grid.constBegin(); it != m_grid.constEnd(); ++it)
        grid.insert(it.key(), QJsonValue::fromVariant(it.value()));
    report.insert(QStringLiteral("grid"), grid);
    report.insert(QStringLiteral("status"), m_status);
    return QString::fromUtf8(QJsonDocument(report).toJson(QJsonDocument::Compact));
}
