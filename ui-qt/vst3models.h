#pragma once

#include <QAbstractListModel>
#include <QJsonArray>
#include <QList>
#include <QString>
#include <QVariantMap>

// Bounded list models for the VST3 dock.
//
// The C ABI returns JSON, never Qt containers. Vst3Bridge parses that JSON once
// and feeds these models, which cap their row count so a plugin with thousands
// of parameters (or a folder with hundreds of bundles) cannot grow the QML
// scene without bound.

// One row per scanned plugin bundle/class: path, cid, name, vendor, category.
class Vst3PluginModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        PathRole = Qt::UserRole + 1,
        CidRole,
        NameRole,
        VendorRole,
        CategoryRole,
        LabelRole,
    };

    explicit Vst3PluginModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    static constexpr int kMaxRows = 400;

    int count() const { return m_rows.size(); }
    int droppedCount() const { return m_dropped; }

    void setPlugins(const QJsonArray &plugins);
    void clear();

    QVariantMap plugin(int row) const;
    QString pathAt(int row) const;
    QString cidAt(int row) const;
    QString nameAt(int row) const;
    int findContains(const QString &text) const;

private:
    struct Entry {
        QString path;
        QString cid;
        QString name;
        QString vendor;
        QString category;
        QString label;
    };

    QList<Entry> m_rows;
    int m_dropped = 0;
};

// One row per visible parameter. `steps` follows the ABI: 0 continuous,
// 1 toggle, n gives n+1 steps. `value` and `defaultValue` are normalised 0..1.
class Vst3ParamModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        ParamIdRole = Qt::UserRole + 1,
        ParamNameRole,
        UnitsRole,
        StepsRole,
        DefaultValueRole,
        ValueRole,
        DisplayRole,
        ReadOnlyRole,
        BypassRole,
    };

    explicit Vst3ParamModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    static constexpr int kMaxRows = 1024;

    int count() const { return m_rows.size(); }
    int droppedCount() const { return m_dropped; }

    // Replaces the whole model (plugin load, program change).
    void setParams(const QJsonArray &params);
    // Mirrors values/display text from a poll; emits dataChanged only for rows
    // whose value or display changed. Returns true if anything changed.
    bool updateValues(const QJsonArray &params);
    void setValue(quint32 id, double value, const QString &display);
    void clear();

    QVariantMap param(int row) const;
    int rowForId(quint32 id) const;

private:
    struct Entry {
        quint32 id = 0;
        QString name;
        QString units;
        int steps = 0;
        double defaultValue = 0.0;
        double value = 0.0;
        QString display;
        bool readOnly = false;
        bool bypass = false;
    };

    QList<Entry> m_rows;
    int m_dropped = 0;
};
