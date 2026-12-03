#include "vst3models.h"

#include <QJsonObject>
#include <QJsonValue>

namespace {

QString jsonString(const QJsonObject &object, const char *key)
{
    return object.value(QLatin1String(key)).toString();
}

int jsonInt(const QJsonObject &object, const char *key, int fallback = 0)
{
    const QJsonValue value = object.value(QLatin1String(key));
    if (value.isDouble())
        return value.toInt(fallback);
    if (value.isBool())
        return value.toBool() ? 1 : 0;
    return fallback;
}

double jsonDouble(const QJsonObject &object, const char *key, double fallback = 0.0)
{
    const QJsonValue value = object.value(QLatin1String(key));
    return value.isDouble() ? value.toDouble() : fallback;
}

bool jsonBool(const QJsonObject &object, const char *key, bool fallback = false)
{
    const QJsonValue value = object.value(QLatin1String(key));
    if (value.isBool())
        return value.toBool();
    if (value.isDouble())
        return value.toInt() != 0;
    return fallback;
}

} // namespace

// ---------------------------------------------------------------- plugins

Vst3PluginModel::Vst3PluginModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int Vst3PluginModel::rowCount(const QModelIndex &parent) const
{
    if (parent.isValid())
        return 0;
    return static_cast<int>(m_rows.size());
}

QVariant Vst3PluginModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Entry &entry = m_rows.at(index.row());
    switch (role) {
    case PathRole:
        return entry.path;
    case CidRole:
        return entry.cid;
    case NameRole:
        return entry.name;
    case VendorRole:
        return entry.vendor;
    case CategoryRole:
        return entry.category;
    case LabelRole:
        return entry.label;
    default:
        return {};
    }
}

QHash<int, QByteArray> Vst3PluginModel::roleNames() const
{
    return {
        { PathRole, "path" },
        { CidRole, "cid" },
        { NameRole, "name" },
        { VendorRole, "vendor" },
        { CategoryRole, "category" },
        { LabelRole, "label" },
    };
}

void Vst3PluginModel::setPlugins(const QJsonArray &plugins)
{
    beginResetModel();
    m_rows.clear();
    m_dropped = 0;
    for (const QJsonValue &value : plugins) {
        const QJsonObject object = value.toObject();
        const QString path = jsonString(object, "path");
        const QString cid = jsonString(object, "cid");
        const QString name = jsonString(object, "name");
        if (path.isEmpty() || cid.isEmpty())
            continue;
        if (m_rows.size() >= kMaxRows) {
            ++m_dropped;
            continue;
        }
        Entry entry;
        entry.path = path;
        entry.cid = cid;
        entry.name = name.isEmpty() ? QStringLiteral("<unnamed>") : name;
        entry.vendor = jsonString(object, "vendor");
        entry.category = jsonString(object, "category");
        entry.label = entry.vendor.isEmpty()
            ? entry.name
            : QStringLiteral("%1 · %2").arg(entry.name, entry.vendor);
        m_rows.append(entry);
    }
    endResetModel();
}

void Vst3PluginModel::clear()
{
    if (m_rows.isEmpty() && m_dropped == 0)
        return;
    beginResetModel();
    m_rows.clear();
    m_dropped = 0;
    endResetModel();
}

QVariantMap Vst3PluginModel::plugin(int row) const
{
    QVariantMap map;
    if (row < 0 || row >= m_rows.size())
        return map;
    const Entry &entry = m_rows.at(row);
    map.insert(QStringLiteral("path"), entry.path);
    map.insert(QStringLiteral("cid"), entry.cid);
    map.insert(QStringLiteral("name"), entry.name);
    map.insert(QStringLiteral("vendor"), entry.vendor);
    map.insert(QStringLiteral("category"), entry.category);
    map.insert(QStringLiteral("label"), entry.label);
    return map;
}

QString Vst3PluginModel::pathAt(int row) const
{
    return (row < 0 || row >= m_rows.size()) ? QString() : m_rows.at(row).path;
}

QString Vst3PluginModel::cidAt(int row) const
{
    return (row < 0 || row >= m_rows.size()) ? QString() : m_rows.at(row).cid;
}

QString Vst3PluginModel::nameAt(int row) const
{
    return (row < 0 || row >= m_rows.size()) ? QString() : m_rows.at(row).name;
}

int Vst3PluginModel::findContains(const QString &text) const
{
    const QString needle = text.trimmed();
    if (needle.isEmpty())
        return -1;
    for (int row = 0; row < m_rows.size(); ++row) {
        const Entry &entry = m_rows.at(row);
        if (entry.name.contains(needle, Qt::CaseInsensitive)
            || entry.vendor.contains(needle, Qt::CaseInsensitive)
            || entry.category.contains(needle, Qt::CaseInsensitive)) {
            return row;
        }
    }
    return -1;
}

// ------------------------------------------------------------- parameters

Vst3ParamModel::Vst3ParamModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int Vst3ParamModel::rowCount(const QModelIndex &parent) const
{
    if (parent.isValid())
        return 0;
    return static_cast<int>(m_rows.size());
}

QVariant Vst3ParamModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Entry &entry = m_rows.at(index.row());
    switch (role) {
    case ParamIdRole:
        return entry.id;
    case ParamNameRole:
        return entry.name;
    case UnitsRole:
        return entry.units;
    case StepsRole:
        return entry.steps;
    case DefaultValueRole:
        return entry.defaultValue;
    case ValueRole:
        return entry.value;
    case DisplayRole:
        return entry.display;
    case ReadOnlyRole:
        return entry.readOnly;
    case BypassRole:
        return entry.bypass;
    default:
        return {};
    }
}

QHash<int, QByteArray> Vst3ParamModel::roleNames() const
{
    return {
        { ParamIdRole, "paramId" },
        { ParamNameRole, "paramName" },
        { UnitsRole, "units" },
        { StepsRole, "steps" },
        { DefaultValueRole, "defaultValue" },
        { ValueRole, "value" },
        { DisplayRole, "display" },
        { ReadOnlyRole, "readOnly" },
        { BypassRole, "isBypass" },
    };
}

void Vst3ParamModel::setParams(const QJsonArray &params)
{
    beginResetModel();
    m_rows.clear();
    m_dropped = 0;
    for (const QJsonValue &value : params) {
        const QJsonObject object = value.toObject();
        const QJsonValue idValue = object.value(QLatin1String("id"));
        if (!idValue.isDouble())
            continue;
        if (m_rows.size() >= kMaxRows) {
            ++m_dropped;
            continue;
        }
        Entry entry;
        entry.id = static_cast<quint32>(idValue.toDouble());
        entry.name = jsonString(object, "name");
        entry.units = jsonString(object, "units");
        entry.steps = jsonInt(object, "steps");
        entry.defaultValue = jsonDouble(object, "default");
        entry.value = jsonDouble(object, "value");
        entry.display = jsonString(object, "display");
        entry.readOnly = jsonBool(object, "read_only");
        entry.bypass = jsonBool(object, "is_bypass");
        m_rows.append(entry);
    }
    endResetModel();
}

bool Vst3ParamModel::updateValues(const QJsonArray &params)
{
    bool changed = false;
    for (const QJsonValue &value : params) {
        const QJsonObject object = value.toObject();
        const QJsonValue idValue = object.value(QLatin1String("id"));
        if (!idValue.isDouble())
            continue;
        const quint32 id = static_cast<quint32>(idValue.toDouble());
        const int row = rowForId(id);
        if (row < 0)
            continue;
        Entry &entry = m_rows[row];
        const double nextValue = jsonDouble(object, "value", entry.value);
        const QString nextDisplay = jsonString(object, "display");
        const QString displayValue = nextDisplay.isEmpty() ? entry.display : nextDisplay;
        if (qFuzzyCompare(entry.value + 1.0, nextValue + 1.0)
            && entry.display == displayValue) {
            continue;
        }
        entry.value = nextValue;
        entry.display = displayValue;
        const QModelIndex modelIndex = index(row, 0);
        emit dataChanged(modelIndex, modelIndex,
                         { ValueRole, DisplayRole });
        changed = true;
    }
    return changed;
}

void Vst3ParamModel::setValue(quint32 id, double value, const QString &display)
{
    const int row = rowForId(id);
    if (row < 0)
        return;
    Entry &entry = m_rows[row];
    entry.value = value;
    if (!display.isEmpty())
        entry.display = display;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, { ValueRole, DisplayRole });
}

void Vst3ParamModel::clear()
{
    if (m_rows.isEmpty() && m_dropped == 0)
        return;
    beginResetModel();
    m_rows.clear();
    m_dropped = 0;
    endResetModel();
}

QVariantMap Vst3ParamModel::param(int row) const
{
    QVariantMap map;
    if (row < 0 || row >= m_rows.size())
        return map;
    const Entry &entry = m_rows.at(row);
    map.insert(QStringLiteral("paramId"), entry.id);
    map.insert(QStringLiteral("paramName"), entry.name);
    map.insert(QStringLiteral("units"), entry.units);
    map.insert(QStringLiteral("steps"), entry.steps);
    map.insert(QStringLiteral("defaultValue"), entry.defaultValue);
    map.insert(QStringLiteral("value"), entry.value);
    map.insert(QStringLiteral("display"), entry.display);
    map.insert(QStringLiteral("readOnly"), entry.readOnly);
    map.insert(QStringLiteral("isBypass"), entry.bypass);
    return map;
}

int Vst3ParamModel::rowForId(quint32 id) const
{
    for (int row = 0; row < m_rows.size(); ++row) {
        if (m_rows.at(row).id == id)
            return row;
    }
    return -1;
}
