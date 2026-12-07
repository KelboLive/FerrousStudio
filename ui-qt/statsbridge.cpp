#include "statsbridge.h"

#include "enginebridge.h"

#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>

#include <algorithm>
#include <cmath>
#include <iterator>

namespace {

constexpr int kOutputPollEvery = 4; // 250 ms ticks -> 1 Hz outputs snapshot

QJsonObject parseObject(const QString &json)
{
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    return document.isObject() ? document.object() : QJsonObject();
}

double numberOr(const QJsonObject &object, const char *key, double fallback)
{
    const QJsonValue value = object.value(QLatin1String(key));
    return value.isDouble() ? value.toDouble() : fallback;
}

quint64 u64Or(const QJsonObject &object, const char *key, quint64 fallback = 0)
{
    const QJsonValue value = object.value(QLatin1String(key));
    return value.isDouble() ? static_cast<quint64>(value.toDouble()) : fallback;
}

QString formatElapsed(double seconds)
{
    const qint64 total = static_cast<qint64>(seconds < 0 ? 0 : seconds);
    const qint64 hours = total / 3600;
    const qint64 minutes = (total % 3600) / 60;
    const qint64 secs = total % 60;
    if (hours > 0) {
        return QStringLiteral("%1:%2:%3")
            .arg(hours)
            .arg(minutes, 2, 10, QLatin1Char('0'))
            .arg(secs, 2, 10, QLatin1Char('0'));
    }
    return QStringLiteral("%1:%2")
        .arg(minutes, 2, 10, QLatin1Char('0'))
        .arg(secs, 2, 10, QLatin1Char('0'));
}

// A round axis ceiling for a graph: 1/2/5 x 10^n, at least 1.
double niceMax(double value)
{
    if (!(value > 0.0) || !std::isfinite(value))
        return 1.0;
    const double magnitude = std::pow(10.0, std::floor(std::log10(value)));
    const double scaled = value / magnitude;
    double step = 10.0;
    if (scaled <= 1.0)
        step = 1.0;
    else if (scaled <= 2.0)
        step = 2.0;
    else if (scaled <= 5.0)
        step = 5.0;
    return step * magnitude;
}

QString statusForFraction(double fraction, double warnAt, double badAt)
{
    if (!(fraction >= 0.0))
        return QStringLiteral("idle");
    if (fraction >= badAt)
        return QStringLiteral("bad");
    if (fraction >= warnAt)
        return QStringLiteral("warn");
    return QStringLiteral("ok");
}

// Link health bands (docs: ui-qt/README.md "Ferrous Link panel"). A window
// with no samples is "no data", never "good"; decode is only considered when
// the window actually carries decode times (`decodes > 0`).
constexpr int kLinkGoodLossPermille = 1;
constexpr int kLinkWarnLossPermille = 10;
constexpr int kLinkGoodLatePermille = 1;
constexpr int kLinkWarnLatePermille = 10;
constexpr double kLinkGoodDecodeP95Ms = 30.0;
constexpr double kLinkWarnDecodeP95Ms = 60.0;

QString formatKbps(double kbps)
{
    if (!(kbps > 0.0))
        return QStringLiteral("—");
    if (kbps >= 1000.0)
        return QStringLiteral("%1 Mbps").arg(kbps / 1000.0, 0, 'f', 1);
    return QStringLiteral("%1 kbps").arg(kbps, 0, 'f', 0);
}

// Scene item ids arrive as JSON numbers; a name may be a string. Never print
// "0" for an absent id.
QString jsonScalarText(const QJsonValue &value)
{
    if (value.isString())
        return value.toString();
    if (value.isDouble())
        return QString::number(static_cast<qulonglong>(value.toDouble()));
    return QString();
}

} // namespace

// ---------------------------------------------------------------------------
// StatRowModel
// ---------------------------------------------------------------------------

StatRowModel::StatRowModel(QString group, QObject *parent)
    : QAbstractListModel(parent), m_group(std::move(group))
{
}

int StatRowModel::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : m_rows.size();
}

QVariant StatRowModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Row &row = m_rows.at(index.row());
    switch (role) {
    case StatIdRole: return row.id;
    case LabelRole: return row.label;
    case ValueRole: return row.value;
    case UnitRole: return row.unit;
    case StatusRole: return row.status;
    case NoteRole: return row.note;
    case ProgressRole: return row.progress;
    case ShownRole: return row.shown;
    default: return {};
    }
}

QHash<int, QByteArray> StatRowModel::roleNames() const
{
    return {
        {StatIdRole, "statId"},
        {LabelRole, "label"},
        {ValueRole, "value"},
        {UnitRole, "unit"},
        {StatusRole, "status"},
        {NoteRole, "note"},
        {ProgressRole, "progress"},
        {ShownRole, "shown"},
    };
}

void StatRowModel::addRow(const QString &id, const QString &label)
{
    if (m_index.contains(id))
        return;
    const int row = m_rows.size();
    beginInsertRows(QModelIndex(), row, row);
    Row entry;
    entry.id = id;
    entry.label = label;
    entry.value = QStringLiteral("—");
    entry.status = QStringLiteral("idle");
    m_rows.append(entry);
    m_index.insert(id, row);
    endInsertRows();
}

int StatRowModel::indexOf(const QString &id) const
{
    const auto it = m_index.constFind(id);
    return it == m_index.constEnd() ? -1 : it.value();
}

bool StatRowModel::setRow(const QString &id, const QString &value, const QString &unit,
                          const QString &status, double progress, const QString &note)
{
    const int row = indexOf(id);
    if (row < 0)
        return false;
    Row &entry = m_rows[row];
    if (entry.value == value && entry.unit == unit && entry.status == status
        && qFuzzyCompare(entry.progress + 2.0, progress + 2.0) && entry.note == note) {
        return false;
    }
    entry.value = value;
    entry.unit = unit;
    entry.status = status;
    entry.progress = progress;
    entry.note = note;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex,
                     {ValueRole, UnitRole, StatusRole, ProgressRole, NoteRole});
    return true;
}

bool StatRowModel::setText(const QString &id, const QString &value, const QString &unit,
                           const QString &note)
{
    return setRow(id, value, unit, QStringLiteral("none"), -1.0, note);
}

void StatRowModel::clearValues()
{
    for (int row = 0; row < m_rows.size(); ++row) {
        Row &entry = m_rows[row];
        entry.value = QStringLiteral("—");
        entry.unit.clear();
        entry.status = QStringLiteral("idle");
        entry.progress = -1.0;
        entry.note.clear();
    }
    if (!m_rows.isEmpty())
        emit dataChanged(index(0, 0), index(m_rows.size() - 1, 0));
}

bool StatRowModel::isVisible(const QString &id) const
{
    const int row = indexOf(id);
    return row >= 0 && m_rows.at(row).shown;
}

bool StatRowModel::setVisible(const QString &id, bool visible)
{
    const int row = indexOf(id);
    if (row < 0 || m_rows.at(row).shown == visible)
        return false;
    m_rows[row].shown = visible;
    const QModelIndex modelIndex = index(row, 0);
    emit dataChanged(modelIndex, modelIndex, {ShownRole});
    emit visibilityChanged();
    return true;
}

bool StatRowModel::anyVisible() const
{
    return std::any_of(m_rows.cbegin(), m_rows.cend(),
                       [](const Row &row) { return row.shown; });
}

QStringList StatRowModel::ids() const
{
    QStringList list;
    list.reserve(m_rows.size());
    for (const Row &row : m_rows)
        list.append(row.id);
    return list;
}

QStringList StatRowModel::hiddenIds() const
{
    QStringList list;
    for (const Row &row : m_rows) {
        if (!row.shown)
            list.append(row.id);
    }
    return list;
}

// ---------------------------------------------------------------------------
// StatGroupModel
// ---------------------------------------------------------------------------

StatGroupModel::StatGroupModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int StatGroupModel::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : m_groups.size();
}

QVariant StatGroupModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_groups.size())
        return {};
    const Group &group = m_groups.at(index.row());
    switch (role) {
    case TitleRole: return group.title;
    case RowsRole: return QVariant::fromValue<QObject *>(group.rows);
    case GroupShownRole: return group.shown;
    default: return {};
    }
}

QHash<int, QByteArray> StatGroupModel::roleNames() const
{
    return {
        {TitleRole, "title"},
        {RowsRole, "rows"},
        {GroupShownRole, "groupShown"},
    };
}

void StatGroupModel::addGroup(StatRowModel *rows)
{
    if (rows == nullptr)
        return;
    const int row = m_groups.size();
    beginInsertRows(QModelIndex(), row, row);
    m_groups.append(Group{rows->group(), rows, true});
    endInsertRows();
}

void StatGroupModel::refreshVisibility()
{
    if (m_groups.isEmpty())
        return;
    const QModelIndex first = index(0, 0);
    const QModelIndex last = index(m_groups.size() - 1, 0);
    for (Group &group : m_groups) {
        const bool shown = group.rows != nullptr && group.rows->anyVisible();
        group.shown = shown;
    }
    emit dataChanged(first, last, {GroupShownRole});
}

// ---------------------------------------------------------------------------
// OutputRowModel
// ---------------------------------------------------------------------------

OutputRowModel::OutputRowModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int OutputRowModel::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : m_rows.size();
}

QVariant OutputRowModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Row &row = m_rows.at(index.row());
    switch (role) {
    case RowIdRole: return row.id;
    case LabelRole: return row.label;
    case KindRole: return row.kind;
    case StateRole: return row.state;
    case StateTextRole: return row.stateText;
    case TimeTextRole: return row.timeText;
    case BitrateTextRole: return row.bitrateText;
    case SkippedTextRole: return row.skippedText;
    case SpeedTextRole: return row.speedText;
    case ActiveRole: return row.active;
    case ErrorTextRole: return row.errorText;
    default: return {};
    }
}

QHash<int, QByteArray> OutputRowModel::roleNames() const
{
    return {
        {RowIdRole, "rowId"},
        {LabelRole, "label"},
        {KindRole, "kind"},
        {StateRole, "state"},
        {StateTextRole, "stateText"},
        {TimeTextRole, "timeText"},
        {BitrateTextRole, "bitrateText"},
        {SkippedTextRole, "skippedText"},
        {SpeedTextRole, "speedText"},
        {ActiveRole, "active"},
        {ErrorTextRole, "errorText"},
    };
}

void OutputRowModel::setRows(const QVector<Row> &rows)
{
    bool sameIds = rows.size() == m_rows.size();
    if (sameIds) {
        for (int i = 0; i < rows.size(); ++i) {
            if (rows.at(i).id != m_rows.at(i).id) {
                sameIds = false;
                break;
            }
        }
    }
    if (!sameIds) {
        beginResetModel();
        m_rows = rows;
        endResetModel();
        return;
    }
    for (int i = 0; i < rows.size(); ++i) {
        const Row &next = rows.at(i);
        Row &current = m_rows[i];
        const bool changed = current.label != next.label || current.kind != next.kind
                             || current.state != next.state || current.stateText != next.stateText
                             || current.timeText != next.timeText
                             || current.bitrateText != next.bitrateText
                             || current.skippedText != next.skippedText
                             || current.speedText != next.speedText
                             || current.active != next.active
                             || current.errorText != next.errorText;
        if (!changed)
            continue;
        current = next;
        const QModelIndex modelIndex = index(i, 0);
        emit dataChanged(modelIndex, modelIndex,
                         {LabelRole, KindRole, StateRole, StateTextRole, TimeTextRole,
                          BitrateTextRole, SkippedTextRole, SpeedTextRole, ActiveRole,
                          ErrorTextRole});
    }
}

QString OutputRowModel::activeBitrateText() const
{
    // Rows are record / stream / replay / vcam in that order; the first active
    // one owns the header chip. A running slot without a bitrate yet (the first
    // sample after start) answers "", so the chip simply omits the segment.
    for (const Row &row : m_rows) {
        if (row.active && !row.bitrateText.isEmpty())
            return row.bitrateText;
    }
    return {};
}

// ---------------------------------------------------------------------------
// LinkSenderModel
// ---------------------------------------------------------------------------

LinkSenderModel::LinkSenderModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int LinkSenderModel::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : m_rows.size();
}

QVariant LinkSenderModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Row &row = m_rows.at(index.row());
    switch (role) {
    case SenderIdRole: return row.id;
    case SenderNameRole: return row.name;
    case EndpointRole: return row.endpoint;
    case TargetRole: return row.target;
    case CodecRole: return row.codec;
    case FpsRole: return row.fps;
    case BitrateRole: return row.bitrate;
    case ClientsRole: return row.clients;
    case DroppedRole: return row.dropped;
    case SkippedRole: return row.skipped;
    case SenderStateRole: return row.stateText;
    case SenderActiveRole: return row.active;
    default: return {};
    }
}

QHash<int, QByteArray> LinkSenderModel::roleNames() const
{
    return {
        {SenderIdRole, "senderId"},
        {SenderNameRole, "senderName"},
        {EndpointRole, "endpoint"},
        {TargetRole, "target"},
        {CodecRole, "codec"},
        {FpsRole, "fps"},
        {BitrateRole, "bitrate"},
        {ClientsRole, "clients"},
        {DroppedRole, "dropped"},
        {SkippedRole, "skipped"},
        {SenderStateRole, "senderState"},
        {SenderActiveRole, "senderActive"},
    };
}

void LinkSenderModel::setRows(const QVector<Row> &rows)
{
    bool sameIds = rows.size() == m_rows.size();
    if (sameIds) {
        for (int i = 0; i < rows.size(); ++i) {
            if (rows.at(i).id != m_rows.at(i).id) {
                sameIds = false;
                break;
            }
        }
    }
    if (!sameIds) {
        beginResetModel();
        m_rows = rows;
        endResetModel();
        return;
    }
    for (int i = 0; i < rows.size(); ++i) {
        const Row &next = rows.at(i);
        Row &current = m_rows[i];
        const bool changed = current.name != next.name || current.endpoint != next.endpoint
                             || current.target != next.target || current.codec != next.codec
                             || current.fps != next.fps || current.bitrate != next.bitrate
                             || current.clients != next.clients || current.dropped != next.dropped
                             || current.skipped != next.skipped
                             || current.stateText != next.stateText
                             || current.active != next.active;
        if (!changed)
            continue;
        current = next;
        const QModelIndex modelIndex = index(i, 0);
        emit dataChanged(modelIndex, modelIndex, {SenderNameRole, EndpointRole, TargetRole,
                                                  CodecRole, FpsRole, BitrateRole, ClientsRole,
                                                  DroppedRole, SkippedRole, SenderStateRole,
                                                  SenderActiveRole});
    }
}

// ---------------------------------------------------------------------------
// LinkReceiverModel
// ---------------------------------------------------------------------------

LinkReceiverModel::LinkReceiverModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int LinkReceiverModel::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : m_rows.size();
}

QVariant LinkReceiverModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Row &row = m_rows.at(index.row());
    switch (role) {
    case ReceiverIdRole: return row.id;
    case ReceiverNameRole: return row.name;
    case SenderRole: return row.sender;
    case HealthRole: return row.health;
    case HealthTextRole: return row.healthText;
    case JitterP95Role: return row.jitterP95;
    case JitterStdRole: return row.jitterStd;
    case LossPermilleRole: return row.lossPermille;
    case LatePermilleRole: return row.latePermille;
    case DecodeP50Role: return row.decodeP50;
    case DecodeP95Role: return row.decodeP95;
    case DecodeP99Role: return row.decodeP99;
    case ReorderedRole: return QVariant::fromValue(row.reordered);
    case WindowMsRole: return row.windowMs;
    case SamplesRole: return row.samples;
    case DisplayedRole: return row.displayed;
    case DecodesRole: return row.decodes;
    case HasDataRole: return row.hasData;
    case JitterTextRole: return row.jitterText;
    case RatesTextRole: return row.ratesText;
    case DecodeTextRole: return row.decodeText;
    case WindowTextRole: return row.windowText;
    case StateRole: return row.state;
    case StateTextRole: return row.stateText;
    case ErrorTextRole: return row.errorText;
    case RateTextRole: return row.rateText;
    default: return {};
    }
}

QHash<int, QByteArray> LinkReceiverModel::roleNames() const
{
    return {
        {ReceiverIdRole, "receiverId"},
        {ReceiverNameRole, "receiverName"},
        {SenderRole, "sender"},
        {HealthRole, "health"},
        {HealthTextRole, "healthText"},
        {JitterP95Role, "jitterP95"},
        {JitterStdRole, "jitterStd"},
        {LossPermilleRole, "lossPermille"},
        {LatePermilleRole, "latePermille"},
        {DecodeP50Role, "decodeP50"},
        {DecodeP95Role, "decodeP95"},
        {DecodeP99Role, "decodeP99"},
        {ReorderedRole, "reordered"},
        {WindowMsRole, "windowMs"},
        {SamplesRole, "samples"},
        {DisplayedRole, "displayed"},
        {DecodesRole, "decodes"},
        {HasDataRole, "hasData"},
        {JitterTextRole, "jitterText"},
        {RatesTextRole, "ratesText"},
        {DecodeTextRole, "decodeText"},
        {WindowTextRole, "windowText"},
        {StateRole, "receiverState"},
        {StateTextRole, "stateText"},
        {ErrorTextRole, "errorText"},
        {RateTextRole, "rateText"},
    };
}

void LinkReceiverModel::setRows(const QVector<Row> &rows)
{
    bool sameIds = rows.size() == m_rows.size();
    if (sameIds) {
        for (int i = 0; i < rows.size(); ++i) {
            if (rows.at(i).id != m_rows.at(i).id) {
                sameIds = false;
                break;
            }
        }
    }
    if (!sameIds) {
        beginResetModel();
        m_rows = rows;
        endResetModel();
        return;
    }
    for (int i = 0; i < rows.size(); ++i) {
        const Row &next = rows.at(i);
        Row &current = m_rows[i];
        const bool changed =
            current.name != next.name || current.sender != next.sender
            || current.jitterP95 != next.jitterP95 || current.jitterStd != next.jitterStd
            || current.lossPermille != next.lossPermille
            || current.latePermille != next.latePermille
            || current.decodeP50 != next.decodeP50 || current.decodeP95 != next.decodeP95
            || current.decodeP99 != next.decodeP99 || current.reordered != next.reordered
            || current.windowMs != next.windowMs || current.samples != next.samples
            || current.displayed != next.displayed || current.decodes != next.decodes
            || current.hasData != next.hasData || current.health != next.health
            || current.jitterText != next.jitterText || current.ratesText != next.ratesText
            || current.decodeText != next.decodeText || current.windowText != next.windowText
            || current.state != next.state || current.stateText != next.stateText
            || current.errorText != next.errorText || current.rateText != next.rateText;
        if (!changed)
            continue;
        current = next;
        const QModelIndex modelIndex = index(i, 0);
        emit dataChanged(modelIndex, modelIndex);
    }
}

void LinkReceiverModel::clearWindows(const QString &idOrName)
{
    bool any = false;
    for (int i = 0; i < m_rows.size(); ++i) {
        Row &row = m_rows[i];
        if (row.id != idOrName && row.name != idOrName)
            continue;
        row.jitterP95 = 0.0;
        row.jitterStd = 0.0;
        row.lossPermille = 0;
        row.latePermille = 0;
        row.decodeP50 = 0.0;
        row.decodeP95 = 0.0;
        row.decodeP99 = 0.0;
        row.reordered = 0;
        row.windowMs = 0.0;
        row.samples = 0;
        row.displayed = 0;
        row.decodes = 0;
        row.hasData = false;
        // The window is gone; the connection is not. A live link goes back to "no data",
        // a dead one keeps saying so.
        if (row.state == QLatin1String("error")) {
            row.health = QStringLiteral("error");
            row.healthText = QStringLiteral("Error");
        } else if (row.state == QLatin1String("offline")) {
            row.health = QStringLiteral("offline");
            row.healthText = QStringLiteral("Disconnected");
        } else {
            row.health = QStringLiteral("nodata");
            row.healthText = QStringLiteral("No data");
        }
        row.jitterText = QStringLiteral("—");
        row.ratesText = QStringLiteral("—");
        row.decodeText = QStringLiteral("—");
        row.windowText = QStringLiteral("0 samples · waiting for frames");
        const QModelIndex modelIndex = index(i, 0);
        emit dataChanged(modelIndex, modelIndex);
        any = true;
    }
    if (any)
        qInfo() << "[link] quality window cleared for" << idOrName;
}

// ---------------------------------------------------------------------------
// StageCostModel
// ---------------------------------------------------------------------------

StageCostModel::StageCostModel(bool ranked, QObject *parent)
    : QAbstractListModel(parent), m_ranked(ranked)
{
}

int StageCostModel::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : m_rows.size();
}

QVariant StageCostModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Row &row = m_rows.at(index.row());
    switch (role) {
    case StageIdRole: return row.id;
    case LabelRole: return row.label;
    case PerFrameRole: return row.perFrame;
    case TextRole: return QString::number(row.perFrame, 'f', 2);
    case ShareRole: return row.share;
    case RankRole: return row.rank;
    default: return {};
    }
}

QHash<int, QByteArray> StageCostModel::roleNames() const
{
    return {
        {StageIdRole, "stageId"},
        {LabelRole, "label"},
        {PerFrameRole, "perFrame"},
        {TextRole, "text"},
        {ShareRole, "share"},
        {RankRole, "rank"},
    };
}

void StageCostModel::setStages(const QVector<Row> &rows)
{
    bool sameIds = rows.size() == m_rows.size();
    if (sameIds) {
        for (int i = 0; i < rows.size(); ++i) {
            if (rows.at(i).id != m_rows.at(i).id) {
                sameIds = false;
                break;
            }
        }
    }
    if (!sameIds) {
        beginResetModel();
        m_rows = rows;
        endResetModel();
        return;
    }
    for (int i = 0; i < rows.size(); ++i) {
        const Row &next = rows.at(i);
        Row &current = m_rows[i];
        const bool changed = current.label != next.label
                             || !qFuzzyCompare(current.perFrame + 1.0, next.perFrame + 1.0)
                             || !qFuzzyCompare(current.share + 1.0, next.share + 1.0)
                             || current.rank != next.rank;
        if (!changed)
            continue;
        current = next;
        const QModelIndex modelIndex = index(i, 0);
        emit dataChanged(modelIndex, modelIndex,
                         {LabelRole, PerFrameRole, TextRole, ShareRole, RankRole});
    }
}

// ---------------------------------------------------------------------------
// StatsBridge
// ---------------------------------------------------------------------------

StatsBridge::StatsBridge(EngineBridge *engine, QObject *parent)
    : QObject(parent), m_engine(engine)
{
    m_groups = new StatGroupModel(this);
    m_renderingRows = new StatRowModel(QStringLiteral("Rendering"), this);
    m_studioRows = new StatRowModel(QStringLiteral("Ferrous Studio"), this);
    m_systemRows = new StatRowModel(QStringLiteral("System"), this);
    m_encoderRows = new StatRowModel(QStringLiteral("Encoder"), this);
    m_outputStatRows = new StatRowModel(QStringLiteral("Outputs"), this);

    m_renderingRows->addRow(QStringLiteral("fps"), QStringLiteral("Frame rate"));
    m_renderingRows->addRow(QStringLiteral("frame_interval"), QStringLiteral("Frame interval"));
    m_renderingRows->addRow(QStringLiteral("frame_time"), QStringLiteral("Frame time (render)"));
    m_renderingRows->addRow(QStringLiteral("max_frame"), QStringLiteral("Worst frame (1 s)"));
    m_renderingRows->addRow(QStringLiteral("lagged"), QStringLiteral("Frames missed by render"));
    m_renderingRows->addRow(QStringLiteral("dropped"), QStringLiteral("Frames skipped (pipeline)"));
    m_renderingRows->addRow(QStringLiteral("renderer"), QStringLiteral("Compositor"));
    m_renderingRows->addRow(QStringLiteral("gpu_pass"), QStringLiteral("GPU compositing time"));
    m_renderingRows->addRow(QStringLiteral("gpu_wait"), QStringLiteral("GPU wait"));
    m_renderingRows->addRow(QStringLiteral("gpu_stalls"), QStringLiteral("GPU stalls"));

    m_studioRows->addRow(QStringLiteral("proc_cpu"), QStringLiteral("Process CPU"));
    m_studioRows->addRow(QStringLiteral("proc_gpu"), QStringLiteral("Process GPU"));
    m_studioRows->addRow(QStringLiteral("proc_mem"), QStringLiteral("Process memory"));
    m_studioRows->addRow(QStringLiteral("proc_vram"), QStringLiteral("Process VRAM"));

    m_systemRows->addRow(QStringLiteral("sys_cpu"), QStringLiteral("System CPU"));
    m_systemRows->addRow(QStringLiteral("sys_mem"), QStringLiteral("System memory"));
    m_systemRows->addRow(QStringLiteral("gpu"), QStringLiteral("GPU usage"));
    m_systemRows->addRow(QStringLiteral("vram_used"), QStringLiteral("GPU memory used"));
    m_systemRows->addRow(QStringLiteral("disk_free"), QStringLiteral("Free space (recordings)"));
    m_systemRows->addRow(QStringLiteral("scene_count"), QStringLiteral("Scenes"));

    m_encoderRows->addRow(QStringLiteral("encode"), QStringLiteral("Encode time"));
    m_encoderRows->addRow(QStringLiteral("encoder_sessions"), QStringLiteral("NVENC sessions"));
    m_encoderRows->addRow(QStringLiteral("encoder_groups"), QStringLiteral("Encoder groups"));
    m_encoderRows->addRow(QStringLiteral("encoder_consumers"), QStringLiteral("Encoder consumers"));
    m_encoderRows->addRow(QStringLiteral("encoder_conversions"),
                          QStringLiteral("NV12 conversions / frame"));
    m_encoderRows->addRow(QStringLiteral("encoder_drops"), QStringLiteral("Encoder dropped frames"));
    m_encoderRows->addRow(QStringLiteral("vram_encoder"), QStringLiteral("Encoder VRAM"));
    m_encoderRows->addRow(QStringLiteral("vram_nv12"), QStringLiteral("NV12 VRAM"));
    m_encoderRows->addRow(QStringLiteral("vram_spare"), QStringLiteral("Spare VRAM"));
    m_encoderRows->addRow(QStringLiteral("vram_total"), QStringLiteral("Pipeline VRAM total"));

    m_outputStatRows->addRow(QStringLiteral("out_record"), QStringLiteral("Recording"));
    m_outputStatRows->addRow(QStringLiteral("out_stream"), QStringLiteral("Stream"));
    m_outputStatRows->addRow(QStringLiteral("out_replay"), QStringLiteral("Replay buffer"));
    m_outputStatRows->addRow(QStringLiteral("out_vcam"), QStringLiteral("Virtual camera"));

    m_groups->addGroup(m_renderingRows);
    m_groups->addGroup(m_studioRows);
    m_groups->addGroup(m_systemRows);
    m_groups->addGroup(m_encoderRows);
    m_groups->addGroup(m_outputStatRows);
    m_groups->refreshVisibility();

    m_outputs = new OutputRowModel(this);
    m_linkSenders = new LinkSenderModel(this);
    m_linkReceivers = new LinkReceiverModel(this);
    m_stageCosts = new StageCostModel(false, this);
    m_topStages = new StageCostModel(true, this);

    m_outputSlots.insert(QStringLiteral("record"), OutputSlot{});
    m_outputSlots.insert(QStringLiteral("stream"), OutputSlot{});
    m_outputSlots.insert(QStringLiteral("replay"), OutputSlot{});
    m_outputSlots.insert(QStringLiteral("vcam"), OutputSlot{});

    m_sampleTimer.setInterval(kPollMs);
    connect(&m_sampleTimer, &QTimer::timeout, this, &StatsBridge::poll);

    for (StatRowModel *model : {m_renderingRows, m_studioRows, m_systemRows, m_encoderRows,
                                m_outputStatRows}) {
        connect(model, &StatRowModel::visibilityChanged, this, [this]() {
            if (m_applyHiddenGuard)
                return;
            m_groups->refreshVisibility();
            persistVisibility();
            emit visibleStatsChanged();
        });
    }

    if (m_engine != nullptr) {
        m_engineEpoch = m_engine->engineEpoch();
        connect(m_engine, &EngineBridge::statusChanged, this,
                &StatsBridge::onEngineStatusChanged);
        if (!m_engine->gpuTimestampFfiAvailable()) {
            qInfo().noquote()
                << "[stats] gpu timestamp entry points missing: gpu_ms stays n/a "
                   "(build ferrous-ffi with ferrous_engine_set_gpu_timestamps)";
        }
    }

    loadVisibility();
    updateStatRows();
    updateStatus();
    onEngineStatusChanged();
}

StatsBridge::~StatsBridge()
{
    m_sampleTimer.stop();
    if (m_monitorApplied && m_engine != nullptr && m_engine->statsFfiAvailable())
        m_engine->setSystemMonitor(false);
    if (m_gpuTimestampsApplied && m_engine != nullptr && m_engine->gpuTimestampFfiAvailable())
        m_engine->setGpuTimestamps(false);
}

bool StatsBridge::available() const
{
    return m_engine != nullptr && m_engine->statsFfiAvailable();
}

bool StatsBridge::gpuTimestampsAvailable() const
{
    return m_engine != nullptr && m_engine->gpuTimestampFfiAvailable();
}

QString StatsBridge::detail() const
{
    if (m_engine == nullptr)
        return QStringLiteral("no engine bridge");
    if (!m_engine->statsFfiAvailable()) {
        return QStringLiteral("ferrous_ffi.dll does not export the stats ABI "
                              "(ferrous_engine_stats_json / ferrous_engine_set_system_monitor). "
                              "Build it with: cargo build --release -p ferrous-ffi");
    }
    return QStringLiteral("ferrous_engine_stats_json polled every %1 ms while a dock is open; "
                          "ferrous_outputs_get_json at 1 Hz; system sampler and GPU pass "
                          "timestamps turned on with the first dock and off with the last.")
        .arg(kPollMs);
}

bool StatsBridge::stageWork() const
{
    if (m_stageCosts == nullptr)
        return false;
    for (const StageCostModel::Row &row : m_stageCosts->rows()) {
        if (row.perFrame > 0.0)
            return true;
    }
    return false;
}

QStringList StatsBridge::visibleStats() const{
    QStringList ids;
    for (StatRowModel *model : {m_renderingRows, m_studioRows, m_systemRows, m_encoderRows,
                                m_outputStatRows}) {
        ids.append(model->ids());
    }
    QStringList shown;
    for (const QString &id : ids) {
        if (isVisible(id))
            shown.append(id);
    }
    return shown;
}

QString StatsBridge::statsSummaryText() const
{
    if (!m_haveSample)
        return QStringLiteral("no sample");
    QStringList parts;
    parts << QStringLiteral("%1 fps").arg(m_latest.fps, 0, 'f', 1);
    parts << QStringLiteral("%1 ms").arg(m_latest.renderMs, 0, 'f', 2);
    if (m_latest.gpuValid)
        parts << QStringLiteral("gpu %1 ms").arg(m_latest.gpuMs, 0, 'f', 2);
    else
        parts << QStringLiteral("gpu n/a");
    parts << QStringLiteral("%1/%2 samples").arg(m_count).arg(kCapacity);
    if (m_stale)
        parts << QStringLiteral("stale");
    return parts.join(QStringLiteral(" · "));
}

QString StatsBridge::activeOutputBitrateText() const
{
    return m_outputs ? m_outputs->activeBitrateText() : QString();
}

void StatsBridge::setDockVisible(const QString &id, bool visible)
{
    const bool before = !m_visibleDocks.isEmpty();
    if (visible)
        m_visibleDocks.insert(id);
    else
        m_visibleDocks.remove(id);
    const bool after = !m_visibleDocks.isEmpty();
    if (before != after) {
        qInfo().noquote() << "[stats] docks" << (after ? "opened" : "closed")
                          << "| sampling" << (after ? "on" : "off")
                          << "| visible:" << QStringList(m_visibleDocks.values()).join(',');
    }
    updateSampling();
}

bool StatsBridge::isDockVisible(const QString &id) const
{
    return m_visibleDocks.contains(id);
}

void StatsBridge::setPanelWidth(double width)
{
    const int columns = qBound(1, static_cast<int>((width + 18.0) / 300.0), 4);
    if (columns == m_columns)
        return;
    m_columns = columns;
    emit columnsChanged();
}

void StatsBridge::setVisible(const QString &id, bool visible)
{
    StatRowModel *model = modelForId(id);
    if (model == nullptr) {
        qWarning().noquote() << "[stats] unknown stat id" << id;
        return;
    }
    model->setVisible(id, visible);
}

bool StatsBridge::isVisible(const QString &id) const
{
    const StatRowModel *model = modelForId(id);
    return model == nullptr || model->isVisible(id);
}

void StatsBridge::setAllVisible(bool visible)
{
    QStringList hidden;
    if (!visible) {
        for (StatRowModel *model : {m_renderingRows, m_studioRows, m_systemRows, m_encoderRows,
                                    m_outputStatRows})
            hidden.append(model->ids());
    }
    applyHidden(hidden);
    persistVisibility();
    emit visibleStatsChanged();
}

void StatsBridge::reloadVisibility()
{
    loadVisibility();
    emit visibleStatsChanged();
}

QString StatsBridge::settingsPath() const
{
    if (!m_storagePath.isEmpty())
        return QDir::toNativeSeparators(m_storagePath);
    QSettings probe;
    return QDir::toNativeSeparators(probe.fileName());
}

void StatsBridge::setStoragePath(const QString &iniPath)
{
    m_storagePath = iniPath;
    if (!m_storagePath.isEmpty())
        QDir().mkpath(QFileInfo(m_storagePath).absolutePath());
    loadVisibility();
    emit visibleStatsChanged();
}

// ---------------------------------------------------------------------------
// Ferrous Link dock
// ---------------------------------------------------------------------------

int StatsBridge::linkSenderCount() const
{
    return m_linkSenders->count();
}

int StatsBridge::linkReceiverCount() const
{
    return m_linkReceivers->count();
}

QString StatsBridge::linkSummaryText() const
{
    const int senders = linkSenderCount();
    const int receivers = linkReceiverCount();
    if (senders == 0 && receivers == 0)
        return QStringLiteral("No Link");
    QStringList parts;
    if (senders > 0)
        parts << (senders == 1 ? QStringLiteral("1 sender")
                               : QStringLiteral("%1 senders").arg(senders));
    if (receivers > 0) {
        QString text = receivers == 1 ? QStringLiteral("1 receiver")
                                      : QStringLiteral("%1 receivers").arg(receivers);
        // The rail is the at-a-glance line; a dropped receiver must not read as up.
        int live = 0;
        for (const LinkReceiverModel::Row &row : m_linkReceivers->rows()) {
            if (row.state == QLatin1String("live"))
                ++live;
        }
        if (live < receivers)
            text += QStringLiteral(" (%1 down)").arg(receivers - live);
        parts << text;
    }
    return parts.join(QStringLiteral(" · "));
}

QString StatsBridge::linkHealthThresholdsText() const
{
    return QStringLiteral("Health uses loss, late and decode p95: good ≤ %1‰ loss, "
                          "≤ %2‰ late and decode p95 ≤ %3 ms; warn up to %4‰ / %5‰ / "
                          "%6 ms; poor beyond that. A window with no samples is no data, "
                          "not a perfect link. An errored receiver is Error and one with no "
                          "session is Disconnected, whatever its last window says.")
        .arg(kLinkGoodLossPermille)
        .arg(kLinkGoodLatePermille)
        .arg(kLinkGoodDecodeP95Ms, 0, 'f', 0)
        .arg(kLinkWarnLossPermille)
        .arg(kLinkWarnLatePermille)
        .arg(kLinkWarnDecodeP95Ms, 0, 'f', 0);
}

void StatsBridge::refreshLinkSettings()
{
    if (m_linkSettingsFixtureActive) {
        updateLinkRows();
        return;
    }
    if (m_engine == nullptr)
        return;
    const QString json = m_engine->settingsJson();
    if (json.isEmpty())
        return;
    const QJsonObject root = parseObject(json);
    // An engine that is still starting returns no settings document; keep the
    // last join rather than turning every codec into "not in saved settings".
    if (root.isEmpty() || !root.contains(QStringLiteral("links")))
        return;
    parseLinkConfigs(root.value(QStringLiteral("links")).toArray());
}

bool StatsBridge::resetLinkQuality(const QString &sourceId, const QString &name)
{
    const QString query = !sourceId.isEmpty() ? sourceId : name;
    if (query.isEmpty()) {
        m_lastLinkResetText = QStringLiteral("Reset failed: no receiver id or name");
        emit linkChanged();
        return false;
    }

    qint32 code = FERROUS_E_NOT_RUNNING;
    if (m_engine != nullptr)
        code = m_engine->linkQualityReset(query);
    ++m_linkResetCalls;
    const bool exportOk = code == FERROUS_OK;

    bool fixtureCleared = false;
    if (m_linkFixtureActive) {
        // The verify fixture is the receiver in this run: clear its quality
        // window exactly as the engine would, so the UI evidence is real.
        for (int i = 0; i < m_linkFixture.size(); ++i) {
            QJsonObject object = m_linkFixture.at(i).toObject();
            if (object.value(QStringLiteral("role")).toString()
                != QLatin1String("receiver")) {
                continue;
            }
            const QString id =
                jsonScalarText(object.value(QStringLiteral("source_id")));
            const QString entryName = object.value(QStringLiteral("name")).toString();
            const bool match = (!sourceId.isEmpty() && id == sourceId)
                               || (!name.isEmpty() && entryName == name);
            if (!match)
                continue;
            QJsonObject quality =
                object.value(QStringLiteral("receiver_quality")).toObject();
            quality.insert(QStringLiteral("jitter_ms_p95"), 0.0);
            quality.insert(QStringLiteral("jitter_ms_std"), 0.0);
            quality.insert(QStringLiteral("loss_permille"), 0);
            quality.insert(QStringLiteral("late_permille"), 0);
            quality.insert(QStringLiteral("decode_p50_ms"), 0.0);
            quality.insert(QStringLiteral("decode_p95_ms"), 0.0);
            quality.insert(QStringLiteral("decode_p99_ms"), 0.0);
            quality.insert(QStringLiteral("reordered"), 0);
            quality.insert(QStringLiteral("window_ms"), 0.0);
            quality.insert(QStringLiteral("samples"), 0);
            quality.insert(QStringLiteral("displayed"), 0);
            quality.insert(QStringLiteral("decodes"), 0);
            object.insert(QStringLiteral("receiver_quality"), quality);
            m_linkFixture.replace(i, object);
            fixtureCleared = true;
        }
        if (fixtureCleared)
            parseLinkEntries(m_linkFixture);
    } else if (exportOk) {
        // The engine cleared the window; reflect that immediately instead of
        // drawing the previous sample for up to one output poll.
        m_linkReceivers->clearWindows(query);
    }

    const QString display = name.isEmpty() ? sourceId : name;
    QString exportText;
    if (exportOk) {
        exportText = QStringLiteral("export ok");
    } else {
        exportText = QStringLiteral("export %1").arg(EngineBridge::codeName(code));
        if (m_engine != nullptr) {
            const QString error = m_engine->ffiError();
            if (!error.isEmpty() && error != QLatin1String("no error"))
                exportText += QStringLiteral(" (%1)").arg(error);
        }
    }
    m_lastLinkResetText =
        QStringLiteral("%1: %2 · %3")
            .arg(display,
                 (exportOk || fixtureCleared) ? QStringLiteral("window cleared")
                                              : QStringLiteral("window not cleared"),
                 exportText);
    qInfo().noquote() << "[link] reset" << display << "| export:" << code
                      << "| fixture cleared:" << fixtureCleared;
    emit linkChanged();
    return exportOk || fixtureCleared;
}

void StatsBridge::setLinkFixtureJson(const QString &json)
{
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    QJsonArray entries;
    if (document.isArray()) {
        entries = document.array();
    } else if (document.isObject()) {
        const QJsonObject root = document.object();
        entries = root.value(QStringLiteral("link")).toArray();
        if (root.contains(QStringLiteral("links"))) {
            m_linkSettingsFixtureActive = true;
            parseLinkConfigs(root.value(QStringLiteral("links")).toArray());
        }
    }
    m_linkFixture = entries;
    m_linkFixtureActive = true;
    parseLinkEntries(entries);
    qInfo().noquote() << "[link] verify fixture installed |" << linkReport();
}

void StatsBridge::clearLinkFixture()
{
    m_linkFixture = QJsonArray();
    m_linkFixtureActive = false;
    m_linkSettingsFixtureActive = false;
    m_linkConfigs.clear();
    m_links.clear();
    m_linkSenders->setRows({});
    m_linkReceivers->setRows({});
    m_lastLinkResetText.clear();
    emit linkChanged();
    qInfo().noquote() << "[link] verify fixture cleared";
}

QString StatsBridge::linkReport()
{
    QStringList parts;
    parts << QStringLiteral("fixture=%1").arg(m_linkFixtureActive ? 1 : 0);
    parts << QStringLiteral("senders=%1").arg(linkSenderCount());
    parts << QStringLiteral("receivers=%1").arg(linkReceiverCount());
    parts << QStringLiteral("resets=%1").arg(m_linkResetCalls);
    parts << QStringLiteral("summary=%1").arg(linkSummaryText());

    const QVector<LinkSenderModel::Row> &senders = m_linkSenders->rows();
    for (int i = 0; i < senders.size(); ++i) {
        const LinkSenderModel::Row &row = senders.at(i);
        parts << QStringLiteral("sender[%1]=%2 port=%3 clients=%4 bitrate=%5 codec=%6 "
                                "fps=%7 target=%8 state=%9")
                     .arg(i)
                     .arg(row.name, row.endpoint)
                     .arg(row.clients)
                     .arg(row.bitrate)
                     .arg(row.codec)
                     .arg(row.fps)
                     .arg(row.target)
                     .arg(row.stateText);
    }

    const QVector<LinkReceiverModel::Row> &receivers = m_linkReceivers->rows();
    for (int i = 0; i < receivers.size(); ++i) {
        const LinkReceiverModel::Row &row = receivers.at(i);
        // Whether the receiver is up right now is the first thing a diagnostics bundle must
        // answer: the quality numbers below are the last window and survive a disconnect.
        parts << QStringLiteral("receiver[%1]=%2 name=%3 sender=%4 state=%5 error=%6 rates=%7 "
                                "samples=%8 loss=%9 late=%10 p95=%11 decodes=%12 health=%13 "
                                "window=%14ms reordered=%15")
                     .arg(i)
                     .arg(row.id, row.name, row.sender)
                     .arg(row.state)
                     .arg(row.errorText.isEmpty() ? QStringLiteral("none") : row.errorText)
                     .arg(row.rateText)
                     .arg(row.samples)
                     .arg(row.lossPermille)
                     .arg(row.latePermille)
                     .arg(row.decodeP95, 0, 'f', 2)
                     .arg(row.decodes)
                     .arg(row.health)
                     .arg(row.windowMs, 0, 'f', 0)
                     .arg(row.reordered);
    }
    return parts.join(QStringLiteral(" | "));
}

QString StatsBridge::verifyReport()
{
    QStringList parts;
    parts << QStringLiteral("available=%1").arg(available() ? 1 : 0);
    parts << QStringLiteral("sampling=%1").arg(sampling() ? 1 : 0);
    parts << QStringLiteral("monitor=%1").arg(m_monitorApplied ? 1 : 0);
    parts << QStringLiteral("gpu_timestamps=%1").arg(m_gpuTimestampsApplied ? 1 : 0);
    parts << QStringLiteral("gpu_flag=%1").arg(m_latest.gpuTimestamps ? 1 : 0);
    parts << QStringLiteral("state=%1").arg(m_sampleState);
    parts << QStringLiteral("samples=%1/%2").arg(m_count).arg(kCapacity);
    parts << QStringLiteral("stale=%1").arg(m_stale ? 1 : 0);
    parts << QStringLiteral("system=%1").arg(m_latest.systemPresent ? 1 : 0);
    parts << QStringLiteral("cores=%1").arg(static_cast<int>(m_latest.cores));
    parts << QStringLiteral("gpu=%1").arg(m_latest.gpuValid ? 1 : 0);
    parts << QStringLiteral("json_bytes=%1").arg(m_lastJsonBytes);
    parts << QStringLiteral("columns=%1").arg(m_columns);
    parts << QStringLiteral("series=%1x%2").arg(m_graphSeries.size()).arg(seriesLength());
    parts << QStringLiteral("outputs=%1").arg(m_outputs->count());
    parts << QStringLiteral("stages=%1").arg(m_stageCosts->rows().size());
    parts << QStringLiteral("hidden=%1").arg(m_hidden.size());
    parts << QStringLiteral("fps=%1").arg(m_latest.fps, 0, 'f', 1);
    parts << QStringLiteral("render_ms=%1").arg(m_latest.renderMs, 0, 'f', 2);
    return parts.join(QStringLiteral(" "));
}

QString StatsBridge::visibilityReport()
{
    QStringList hidden;
    for (StatRowModel *model : {m_renderingRows, m_studioRows, m_systemRows, m_encoderRows,
                                m_outputStatRows})
        hidden.append(model->hiddenIds());
    return QStringLiteral("hidden=[%1] visible=%2 settings=%3")
        .arg(hidden.join(','))
        .arg(visibleStats().size())
        .arg(settingsPath());
}

QString StatsBridge::deltaReport()
{
    int negative = 0;
    int nonFinite = 0;
    bool first = true;
    double minimum = 0.0;
    double maximum = 0.0;
    for (int i = 0; i < m_count; ++i) {
        const Sample &sample = sampleAt(i);
        const double values[] = {
            sample.composePerFrame, sample.filterPerFrame, sample.nv12PerFrame,
            sample.copiesPerFrame, sample.readbacksPerFrame, sample.vpBlitsPerFrame,
            sample.encodeSubmitsPerFrame, sample.repeatsPerFrame, sample.skipsPerFrame,
            sample.encoderConversionsPerFrame,
        };
        for (double value : values) {
            if (!std::isfinite(value)) {
                ++nonFinite;
                continue;
            }
            if (value < 0.0)
                ++negative;
            minimum = first ? value : std::min(minimum, value);
            maximum = first ? value : std::max(maximum, value);
            first = false;
        }
    }
    return QStringLiteral("samples=%1 finite=%2 negative=%3 min=%4 max=%5")
        .arg(m_count)
        .arg(nonFinite == 0 ? 1 : 0)
        .arg(negative)
        .arg(minimum, 0, 'f', 4)
        .arg(maximum, 0, 'f', 4);
}

int StatsBridge::seriesCount() const
{
    return m_graphSeries.size();
}

int StatsBridge::seriesLength() const
{
    if (m_graphSeries.isEmpty())
        return 0;
    return m_graphSeries.first().toMap().value(QStringLiteral("values")).toList().size();
}

QString StatsBridge::stageReport()
{
    const QVector<StageCostModel::Row> &rows = m_topStages->rows();
    QStringList parts;
    for (int i = 0; i < rows.size() && i < 3; ++i) {
        parts << QStringLiteral("%1. %2 %3/frame")
                     .arg(rows.at(i).rank)
                     .arg(rows.at(i).label)
                     .arg(rows.at(i).perFrame, 0, 'f', 2);
    }
    if (parts.isEmpty())
        return QStringLiteral("no stages");
    return parts.join(QStringLiteral(" · "));
}

void StatsBridge::onEngineStatusChanged()
{
    if (m_engine == nullptr)
        return;
    const quint64 epoch = m_engine->engineEpoch();
    if (epoch != m_engineEpoch) {
        m_engineEpoch = epoch;
        resetSamples();
        m_outputSlots.clear();
        for (const QString &id : {QStringLiteral("record"), QStringLiteral("stream"),
                                  QStringLiteral("replay"), QStringLiteral("vcam")}) {
            m_outputSlots.insert(id, OutputSlot{});
        }
        m_links.clear();
        m_linkConfigs.clear();
        m_linkSenders->setRows({});
        m_linkReceivers->setRows({});
        m_lastLinkResetText.clear();
        m_destinations.clear();
        m_engineState.clear();
        m_monitorApplied = false;
        m_monitorBusyLogged = false;
        m_gpuTimestampsApplied = false;
        m_gpuTimestampsBusyLogged = false;
        updateStatRows();
        updateOutputRows();
        emit linkChanged();
    }
    updateSampling();
    updateStatus();
    // A dock that was already open when the process started (a saved layout)
    // missed its on-open settings read because the engine was still loading;
    // retry the join on engine state changes while it is visible.
    if (m_visibleDocks.contains(QStringLiteral("link")) && m_linkConfigs.isEmpty())
        refreshLinkSettings();
}

void StatsBridge::resetSamples()
{
    m_count = 0;
    m_head = 0;
    m_haveSample = false;
    m_latest = Sample{};
    m_prevPipeline = PipelineRaw{};
    m_stale = false;
    m_sampleState = QStringLiteral("idle");
    m_graphSeries.clear();
    m_stageCosts->setStages({});
    m_topStages->setStages({});
    m_encoderInfo.clear();
    emit graphSeriesChanged();
    emit sampleUpdated();
}

void StatsBridge::updateSampling()
{
    const bool ready = m_engine != nullptr && m_engine->ready();
    const bool want = !m_visibleDocks.isEmpty() && available() && ready;
    const bool wasActive = m_sampleTimer.isActive();

    if (want && !wasActive) {
        m_tick = 0;
        m_sampleTimer.start();
        poll();
    } else if (!want && wasActive) {
        m_sampleTimer.stop();
    }

    m_monitorDesired = !m_visibleDocks.isEmpty() && available();
    if (m_monitorDesired != m_monitorApplied)
        applyMonitorRequest();

    m_gpuTimestampsDesired = !m_visibleDocks.isEmpty() && available()
                             && m_engine != nullptr && m_engine->gpuTimestampFfiAvailable();
    if (m_gpuTimestampsDesired != m_gpuTimestampsApplied)
        applyGpuTimestampRequest();

    if (m_sampleTimer.isActive() != wasActive) {
        updateStatus();
        emit samplingChanged();
    }
}

void StatsBridge::applyMonitorRequest()
{
    if (m_engine == nullptr || !m_engine->statsFfiAvailable())
        return;
    const qint32 code = m_engine->setSystemMonitor(m_monitorDesired);
    if (code == FERROUS_OK) {
        m_monitorBusyLogged = false;
        if (m_monitorApplied != m_monitorDesired) {
            m_monitorApplied = m_monitorDesired;
            qInfo().noquote() << "[stats] system monitor"
                              << (m_monitorApplied ? "on" : "off");
            updateStatus();
            emit samplingChanged();
        }
        return;
    }
    if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
        // A synchronous command owns the engine: retry on the next tick.
        if (!m_monitorBusyLogged) {
            qInfo().noquote() << "[stats] set_system_monitor"
                              << (m_monitorDesired ? "true" : "false") << "->"
                              << EngineBridge::codeName(code) << "(retrying next tick)";
            m_monitorBusyLogged = true;
        }
        return;
    }
    if (code != FERROUS_E_NOT_RUNNING)
        setLastError(QStringLiteral("set_system_monitor: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
}

void StatsBridge::applyGpuTimestampRequest()
{
    if (m_engine == nullptr || !m_engine->gpuTimestampFfiAvailable())
        return;
    const qint32 code = m_engine->setGpuTimestamps(m_gpuTimestampsDesired);
    if (code == FERROUS_OK) {
        m_gpuTimestampsBusyLogged = false;
        if (m_gpuTimestampsApplied != m_gpuTimestampsDesired) {
            m_gpuTimestampsApplied = m_gpuTimestampsDesired;
            // Read the flag back so "on" means the engine accepted it, not
            // merely that the request was sent.
            const qint32 actual = m_engine->gpuTimestamps();
            if (actual >= 0)
                m_gpuTimestampsApplied = actual != 0;
            qInfo().noquote() << "[stats] gpu timestamps"
                              << (m_gpuTimestampsApplied ? "on" : "off");
            updateStatRows();
            updateStatus();
            emit samplingChanged();
            emit sampleUpdated();
        }
        return;
    }
    if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
        // A synchronous command owns the engine: retry on the next tick.
        if (!m_gpuTimestampsBusyLogged) {
            qInfo().noquote() << "[stats] set_gpu_timestamps"
                              << (m_gpuTimestampsDesired ? "true" : "false") << "->"
                              << EngineBridge::codeName(code) << "(retrying next tick)";
            m_gpuTimestampsBusyLogged = true;
        }
        return;
    }
    if (code == FERROUS_E_NOT_RUNNING) {
        // The engine restarted/stopped; the next engine status change retries.
        return;
    }
    if (!m_gpuTimestampsMissingLogged) {
        qWarning().noquote() << "[stats] set_gpu_timestamps:"
                             << EngineBridge::codeName(code) << m_engine->ffiError();
        m_gpuTimestampsMissingLogged = true;
    }
    setLastError(QStringLiteral("set_gpu_timestamps: %1 - %2")
                     .arg(EngineBridge::codeName(code), m_engine->ffiError()));
}

void StatsBridge::poll()
{
    if (m_engine == nullptr)
        return;
    if (!available()) {
        m_sampleTimer.stop();
        updateStatus();
        emit samplingChanged();
        return;
    }

    if (m_monitorDesired != m_monitorApplied)
        applyMonitorRequest();
    if (m_gpuTimestampsDesired != m_gpuTimestampsApplied)
        applyGpuTimestampRequest();

    QString json;
    const qint32 code = m_engine->statsJson(&json);
    if (code == FERROUS_OK) {
        m_lastJsonBytes = json.size();
        // The device epoch/recovery state comes from this same document (M2
        // stage 5): fold it here, with no extra FFI call, so the GPU banner
        // reacts on this 250 ms cadence while a dock is open.
        m_engine->ingestStatsJson(json);
        QJsonParseError parseError{};
        const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
        if (parseError.error == QJsonParseError::NoError && document.isObject()) {
            const QJsonObject root = document.object();
            const QString state = root.value(QStringLiteral("state")).toString();
            if (state == QLatin1String("running")) {
                parseStats(root);
                setStale(false, state);
            } else {
                // busy/starting/applying: keep the last good sample.
                setStale(true, state.isEmpty() ? QStringLiteral("unknown") : state);
            }
        } else {
            setLastError(QStringLiteral("stats_json parse error: %1").arg(parseError.errorString()));
            setStale(true, QStringLiteral("parse-error"));
        }
    } else if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
        setStale(true, code == FERROUS_E_BUSY ? QStringLiteral("busy") : QStringLiteral("starting"));
    } else if (code == FERROUS_E_NOT_RUNNING) {
        setStale(true, QStringLiteral("not-running"));
        m_sampleTimer.stop();
        updateStatus();
        emit samplingChanged();
        return;
    } else {
        setLastError(QStringLiteral("stats_json: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        setStale(true, QStringLiteral("error"));
    }

    if ((m_tick % kOutputPollEvery) == 0)
        pollOutputs();
    ++m_tick;

    updateStatRows();
    updateOutputRows();
    updateStatus();
}

void StatsBridge::pollOutputs()
{
    if (m_engine == nullptr || !m_engine->outputFfiAvailable())
        return;
    QString json;
    const qint32 code = m_engine->outputsJson(&json);
    if (code != FERROUS_OK) {
        if (code != FERROUS_E_BUSY && code != FERROUS_E_AGAIN && code != FERROUS_E_NOT_RUNNING) {
            qWarning().noquote() << "[stats] outputs_get_json:"
                                 << EngineBridge::codeName(code);
        }
        return;
    }
    const QJsonObject root = parseObject(json);
    if (root.isEmpty())
        return;
    parseOutputs(root);
}

void StatsBridge::parseStats(const QJsonObject &root)
{
    Sample sample = sampleFromJson(root, &m_prevPipeline, &m_prevPipeline);
    // The engine reports the collection flag; when the key is absent (older
    // DLL) fall back to the toggle this bridge requested.
    sample.gpuTimestamps =
        root.value(QStringLiteral("gpu_timestamps")).toBool(m_gpuTimestampsApplied);
    m_latest = sample;
    m_haveSample = true;
    pushSample(sample);
    rebuildSeries();
    rebuildStageCosts();

    const QString sessionsText = QStringLiteral("%1 session%2")
                                     .arg(m_latest.encoderSessions)
                                     .arg(m_latest.encoderSessions == 1
                                              ? QString()
                                              : QStringLiteral("s"));
    const QString groupsText = QStringLiteral("%1 group%2")
                                   .arg(m_latest.encoderGroups)
                                   .arg(m_latest.encoderGroups == 1 ? QString()
                                                                   : QStringLiteral("s"));
    const QString conversionsText =
        QStringLiteral("%1 / frame").arg(m_latest.encoderConversionsPerFrame, 0, 'f', 2);
    const QString dropsText = formatCount(m_latest.encoderDrops);
    const QString vramText = formatBytes(static_cast<double>(m_latest.vramTotal));

    // Encode submission (EMA, `encode_ms`): null while no output runs, so the readout prints a dash
    // rather than a number from a stopped encoder. Parsed here because the encoder group owns it and
    // the row model reads `encoderInfo` (no second sampling path).
    const QJsonValue encodeMsValue = root.value(QStringLiteral("encode_ms"));
    const bool haveEncodeMs = encodeMsValue.isDouble() && encodeMsValue.toDouble() >= 0.0;
    const double encodeMs = haveEncodeMs ? encodeMsValue.toDouble() : -1.0;

    m_encoderInfo = QVariantMap{
        {QStringLiteral("encodeMs"), encodeMs},
        {QStringLiteral("sessions"), QVariant::fromValue(m_latest.encoderSessions)},
        {QStringLiteral("groups"), QVariant::fromValue(m_latest.encoderGroups)},
        {QStringLiteral("consumers"), QVariant::fromValue(m_latest.encoderConsumers)},
        {QStringLiteral("conversionsPerFrame"), m_latest.encoderConversionsPerFrame},
        {QStringLiteral("drops"), QVariant::fromValue(m_latest.encoderDrops)},
        {QStringLiteral("vramBytes"), QVariant::fromValue(m_latest.vramTotal)},
        {QStringLiteral("vramText"), vramText},
        {QStringLiteral("conversionsText"), conversionsText},
        {QStringLiteral("dropsText"), dropsText},
        {QStringLiteral("sessionsText"), sessionsText},
        {QStringLiteral("groupsText"), groupsText},
        {QStringLiteral("summary"),
         QStringLiteral("%1 · %2 · %3 · %4 dropped")
             .arg(sessionsText, groupsText, conversionsText, dropsText)},
    };

    // Destinations ride with the stats snapshot.
    QVector<Destination> destinations;
    const QJsonArray array = root.value(QStringLiteral("destinations")).toArray();
    destinations.reserve(array.size());
    for (const QJsonValue &value : array) {
        const QJsonObject object = value.toObject();
        Destination destination;
        destination.name = object.value(QStringLiteral("name")).toString();
        destination.live = object.value(QStringLiteral("live")).toBool();
        destination.reconnecting = object.value(QStringLiteral("reconnecting")).toBool();
        destination.kbps = object.value(QStringLiteral("kbps")).toDouble();
        destination.skipped = u64Or(object, "skipped");
        if (!destination.name.isEmpty())
            destinations.append(destination);
    }
    m_destinations = destinations;

    emit sampleUpdated();
}

StatsBridge::Sample StatsBridge::sampleFromJson(const QJsonObject &root,
                                                const PipelineRaw *previous,
                                                PipelineRaw *outRaw)
{
    Sample sample;
    sample.fps = numberOr(root, "fps", 0.0);
    sample.frameIntervalMs = sample.fps > 0.01 ? 1000.0 / sample.fps : 0.0;
    sample.renderMs = numberOr(root, "render_ms", 0.0);
    sample.maxFrameMs = numberOr(root, "max_frame_ms", 0.0);
    sample.frames = u64Or(root, "frames");
    sample.laggedFrames = u64Or(root, "lagged_frames");
    sample.gpuStalls = u64Or(root, "gpu_stalls");

    const QJsonValue gpuMs = root.value(QStringLiteral("gpu_ms"));
    sample.gpuMs = gpuMs.isDouble() ? gpuMs.toDouble() : -1.0;
    sample.gpuValid = sample.gpuMs >= 0.0;
    sample.gpuWaitMs = numberOr(root, "gpu_wait_ms", 0.0);

    const QJsonObject pipeline = root.value(QStringLiteral("pipeline")).toObject();
    sample.skippedFrames = u64Or(pipeline, "skipped_frames");
    sample.encoderSessions = u64Or(pipeline, "encoder_sessions");
    sample.encoderGroups = u64Or(pipeline, "encoder_groups");
    sample.encoderConsumers = u64Or(pipeline, "encoder_consumers");
    sample.encoderDrops = u64Or(pipeline, "encoder_dropped_frames");
    sample.vramEncoder = u64Or(pipeline, "vram_encoder_bytes");
    sample.vramNv12 = u64Or(pipeline, "vram_nv12_bytes");
    sample.vramSpare = u64Or(pipeline, "vram_spare_bytes");
    sample.vramTotal = u64Or(pipeline, "vram_bytes");

    PipelineRaw raw;
    raw.valid = true;
    raw.frames = sample.frames;
    raw.compose = u64Or(pipeline, "compose_passes");
    raw.filter = u64Or(pipeline, "filter_passes");
    raw.nv12 = u64Or(pipeline, "nv12_passes");
    raw.copies = u64Or(pipeline, "canvas_copies");
    raw.readbacks = u64Or(pipeline, "readbacks");
    raw.vpBlits = u64Or(pipeline, "video_processor_blits");
    raw.encodeSubmits = u64Or(pipeline, "encode_submits");
    raw.repeats = u64Or(pipeline, "frame_repeats");
    raw.skips = u64Or(pipeline, "skipped_frames");
    raw.conversions = u64Or(pipeline, "encoder_conversions");

    const bool haveDelta = previous != nullptr && previous->valid
                           && raw.frames >= previous->frames;
    const quint64 frameDelta = haveDelta ? raw.frames - previous->frames : 0;
    auto perFrame = [&](quint64 now, quint64 before) -> double {
        if (!haveDelta || frameDelta == 0)
            return 0.0;
        const quint64 delta = now >= before ? now - before : 0;
        return static_cast<double>(delta) / static_cast<double>(frameDelta);
    };
    if (haveDelta) {
        sample.composePerFrame = perFrame(raw.compose, previous->compose);
        sample.filterPerFrame = perFrame(raw.filter, previous->filter);
        sample.nv12PerFrame = perFrame(raw.nv12, previous->nv12);
        sample.copiesPerFrame = perFrame(raw.copies, previous->copies);
        sample.readbacksPerFrame = perFrame(raw.readbacks, previous->readbacks);
        sample.vpBlitsPerFrame = perFrame(raw.vpBlits, previous->vpBlits);
        sample.encodeSubmitsPerFrame = perFrame(raw.encodeSubmits, previous->encodeSubmits);
        sample.repeatsPerFrame = perFrame(raw.repeats, previous->repeats);
        sample.skipsPerFrame = perFrame(raw.skips, previous->skips);
        sample.encoderConversionsPerFrame = perFrame(raw.conversions, previous->conversions);
    }
    if (outRaw != nullptr)
        *outRaw = raw;

    const QJsonObject system = root.value(QStringLiteral("system")).toObject();
    if (!system.isEmpty()) {
        sample.systemPresent = true;
        sample.sysCpu = numberOr(system, "cpu_percent", -1.0);
        sample.cores = numberOr(system, "cores", 0.0);
        sample.sysMemUsed = numberOr(system, "mem_used", -1.0);
        sample.sysMemTotal = numberOr(system, "mem_total", -1.0);
        sample.sysGpu = numberOr(system, "gpu_percent", -1.0);
        sample.vramUsed = numberOr(system, "vram_used", -1.0);
        sample.diskFree = numberOr(system, "disk_free", -1.0);
        const QJsonObject process = system.value(QStringLiteral("process")).toObject();
        sample.procCpu = numberOr(process, "cpu_percent", -1.0);
        sample.procMemBytes = numberOr(process, "mem_bytes", -1.0);
        sample.procGpu = numberOr(process, "gpu_percent", -1.0);
        sample.procVram = numberOr(process, "vram_bytes", -1.0);
    }
    return sample;
}

void StatsBridge::parseOutputs(const QJsonObject &root)
{
    m_engineState = root.value(QStringLiteral("engine_state")).toString();
    auto slot = [&](const char *key) {
        const QJsonObject object = root.value(QLatin1String(key)).toObject();
        OutputSlot result;
        result.state = object.value(QStringLiteral("state")).toString(
            QStringLiteral("stopped"));
        result.active = object.value(QStringLiteral("active")).toBool();
        result.reconnecting = object.value(QStringLiteral("reconnecting")).toBool();
        result.connected = object.value(QStringLiteral("connected")).toBool();
        result.elapsedSecs = object.value(QStringLiteral("elapsed_secs")).toDouble();
        result.frames = u64Or(object, "frames");
        result.skipped = u64Or(object, "frames_skipped");
        result.bitrateKbps = object.value(QStringLiteral("bitrate_kbps")).toDouble();
        result.speed = object.value(QStringLiteral("speed")).toDouble();
        result.path = object.value(QStringLiteral("path")).toString();
        const QJsonValue error = object.value(QStringLiteral("error"));
        result.error = error.isNull() ? QString() : error.toString();
        return result;
    };
    m_outputSlots.insert(QStringLiteral("record"), slot("record"));
    m_outputSlots.insert(QStringLiteral("stream"), slot("stream"));
    m_outputSlots.insert(QStringLiteral("replay"), slot("replay"));
    m_outputSlots.insert(QStringLiteral("vcam"), slot("vcam"));

    // The verify fixture goes through the same parser; the live 1 Hz snapshot
    // is the normal source.
    parseLinkEntries(m_linkFixtureActive ? m_linkFixture
                                        : root.value(QStringLiteral("link")).toArray());
}

void StatsBridge::parseLinkEntries(const QJsonArray &array)
{
    QVector<LinkSlot> senders;
    QVector<LinkReceiverModel::Row> receivers;
    senders.reserve(array.size());
    receivers.reserve(array.size());

    for (const QJsonValue &value : array) {
        const QJsonObject object = value.toObject();
        if (object.isEmpty())
            continue;
        // Receivers are additive entries (`role`); a sender never has one.
        if (object.value(QStringLiteral("role")).toString() == QLatin1String("receiver")) {
            const QJsonObject quality =
                object.value(QStringLiteral("receiver_quality")).toObject();
            LinkReceiverModel::Row row;
            row.id = jsonScalarText(object.value(QStringLiteral("source_id")));
            row.name = object.value(QStringLiteral("name")).toString();
            row.sender = object.value(QStringLiteral("sender")).toString();
            // Live session state. An engine older than these keys (and a --verify
            // fixture written before them) has no `connected`: assume connected, so an
            // old producer's entry is never reported as a dead link.
            const QJsonValue connectedValue = object.value(QStringLiteral("connected"));
            const bool connected =
                connectedValue.isBool() ? connectedValue.toBool() : true;
            const QJsonValue errorValue = object.value(QStringLiteral("error"));
            row.errorText = errorValue.isString() ? errorValue.toString() : QString();
            const double fps = object.value(QStringLiteral("fps")).toDouble();
            const double kbps = object.value(QStringLiteral("kbps")).toDouble();
            const int rttMs = object.value(QStringLiteral("rtt_ms")).toInt();
            const int latencyMs = object.value(QStringLiteral("latency_ms")).toInt();
            const quint64 dropped = u64Or(object, "frames_dropped");
            const quint64 late = u64Or(object, "frames_late");
            const quint64 decodeErrors = u64Or(object, "decode_errors");
            if (connected) {
                row.state = QStringLiteral("live");
                row.stateText = QStringLiteral("Connected");
            } else if (!row.errorText.isEmpty()) {
                // A session error: amber, never red (red is on-air/destructive).
                row.state = QStringLiteral("error");
                row.stateText = QStringLiteral("Error");
            } else {
                // No session and no error (first connect, or the 2 s retry loop).
                row.state = QStringLiteral("offline");
                row.stateText = QStringLiteral("Disconnected");
            }
            QStringList rates;
            if (fps > 0.0)
                rates << QStringLiteral("%1 fps").arg(fps, 0, 'f', 0);
            if (kbps > 0.0)
                rates << formatKbps(kbps);
            if (rttMs > 0)
                rates << QStringLiteral("RTT %1 ms").arg(rttMs);
            if (latencyMs > 0)
                rates << QStringLiteral("%1 ms latency").arg(latencyMs);
            if (dropped > 0)
                rates << QStringLiteral("%1 dropped").arg(dropped);
            if (late > 0)
                rates << QStringLiteral("%1 late").arg(late);
            if (decodeErrors > 0)
                rates << QStringLiteral("%1 decode errors").arg(decodeErrors);
            row.rateText = rates.isEmpty() ? QStringLiteral("—")
                                           : rates.join(QStringLiteral(" · "));
            row.jitterP95 = quality.value(QStringLiteral("jitter_ms_p95")).toDouble();
            row.jitterStd = quality.value(QStringLiteral("jitter_ms_std")).toDouble();
            row.lossPermille = quality.value(QStringLiteral("loss_permille")).toInt();
            row.latePermille = quality.value(QStringLiteral("late_permille")).toInt();
            row.decodeP50 = quality.value(QStringLiteral("decode_p50_ms")).toDouble();
            row.decodeP95 = quality.value(QStringLiteral("decode_p95_ms")).toDouble();
            row.decodeP99 = quality.value(QStringLiteral("decode_p99_ms")).toDouble();
            row.reordered = u64Or(quality, "reordered");
            row.windowMs = quality.value(QStringLiteral("window_ms")).toDouble();
            row.samples = quality.value(QStringLiteral("samples")).toInt();
            row.displayed = quality.value(QStringLiteral("displayed")).toInt();
            row.decodes = quality.value(QStringLiteral("decodes")).toInt();
            // `samples == 0` is "nothing measured yet", not a perfect link.
            row.hasData = row.samples > 0;
            row.health = linkHealth(row);
            row.healthText = linkHealthText(row.health);
            row.jitterText = row.hasData
                                 ? QStringLiteral("%1 ms p95 · %2 ms std")
                                       .arg(row.jitterP95, 0, 'f', 2)
                                       .arg(row.jitterStd, 0, 'f', 2)
                                 : QStringLiteral("—");
            row.ratesText = row.hasData
                                ? QStringLiteral("%1‰ loss · %2‰ late")
                                      .arg(row.lossPermille)
                                      .arg(row.latePermille)
                                : QStringLiteral("—");
            row.decodeText = row.hasData && row.decodes > 0
                                 ? QStringLiteral("p50 %1 · p95 %2 · p99 %3 ms")
                                       .arg(row.decodeP50, 0, 'f', 2)
                                       .arg(row.decodeP95, 0, 'f', 2)
                                       .arg(row.decodeP99, 0, 'f', 2)
                                 : QStringLiteral("no decode times yet");
            if (!row.hasData) {
                row.windowText = QStringLiteral("0 samples · waiting for frames");
            } else if (row.windowMs >= 1000.0) {
                row.windowText = QStringLiteral("%1 s window · %2 samples · %3 reordered")
                                     .arg(row.windowMs / 1000.0, 0, 'f', 2)
                                     .arg(row.samples)
                                     .arg(row.reordered);
            } else {
                row.windowText = QStringLiteral("%1 ms window · %2 samples · %3 reordered")
                                     .arg(row.windowMs, 0, 'f', 0)
                                     .arg(row.samples)
                                     .arg(row.reordered);
            }
            receivers.append(row);
            continue;
        }

        LinkSlot link;
        link.name = object.value(QStringLiteral("name")).toString();
        link.port = object.value(QStringLiteral("port")).toInt();
        link.clients = u64Or(object, "clients");
        link.dropped = u64Or(object, "frames_dropped");
        link.skipped = u64Or(object, "frames_skipped");
        link.kbps = object.value(QStringLiteral("kbps")).toDouble();
        if (!link.name.isEmpty())
            senders.append(link);
    }

    m_links = senders;
    m_linkReceivers->setRows(receivers);
    updateLinkRows();
}

void StatsBridge::parseLinkConfigs(const QJsonArray &links)
{
    QHash<QString, LinkConfig> configs;
    for (const QJsonValue &value : links) {
        const QJsonObject object = value.toObject();
        LinkConfig config;
        config.name = object.value(QStringLiteral("name")).toString();
        if (config.name.isEmpty())
            continue;

        const QJsonObject target = object.value(QStringLiteral("target")).toObject();
        const QString kind = target.value(QStringLiteral("kind")).toString();
        if (kind == QLatin1String("scene"))
            config.target = QStringLiteral("Scene \"%1\"")
                                .arg(target.value(QStringLiteral("name")).toString());
        else if (kind == QLatin1String("source"))
            config.target = QStringLiteral("Source \"%1\"")
                                .arg(target.value(QStringLiteral("name")).toString());
        else
            config.target = QStringLiteral("Program");

        const QJsonObject codec = object.value(QStringLiteral("codec")).toObject();
        const QString codecId = codec.value(QStringLiteral("codec")).toString();
        if (codecId == QLatin1String("jpeg")) {
            config.codec = QStringLiteral("JPEG %1")
                               .arg(codec.value(QStringLiteral("quality")).toInt());
            if (codec.value(QStringLiteral("full_chroma")).toBool())
                config.codec += QStringLiteral(" · 4:4:4");
        } else if (codecId == QLatin1String("lossless")) {
            config.codec = QStringLiteral("Lossless");
        } else if (codecId == QLatin1String("hardware")) {
            const QString encoder = codec.value(QStringLiteral("encoder")).toString();
            config.codec = encoder.isEmpty() ? QStringLiteral("Hardware")
                                             : QStringLiteral("HW %1").arg(encoder);
        } else {
            config.codec = QStringLiteral("—");
        }

        const int fps = object.value(QStringLiteral("fps")).toInt();
        config.fps = fps > 0 ? QStringLiteral("%1 fps").arg(fps)
                             : QStringLiteral("canvas fps");
        configs.insert(config.name, config);
    }
    m_linkConfigs = configs;
    updateLinkRows();
    emit linkChanged();
}

void StatsBridge::updateLinkRows()
{
    QVector<LinkSenderModel::Row> rows;
    rows.reserve(m_links.size());
    for (const LinkSlot &link : m_links) {
        LinkSenderModel::Row row;
        row.id = QStringLiteral("link:") + link.name + QLatin1Char(':')
                 + QString::number(link.port);
        row.name = link.name;
        row.endpoint = QStringLiteral("port %1").arg(link.port);
        const auto config = m_linkConfigs.constFind(link.name);
        if (config != m_linkConfigs.constEnd()) {
            row.target = config->target;
            row.codec = config->codec;
            row.fps = config->fps;
        } else {
            // The runtime snapshot has no codec/fps; do not invent them.
            row.target = QStringLiteral("—");
            row.codec = QStringLiteral("not in saved settings");
            row.fps = QStringLiteral("—");
        }
        row.bitrate = formatKbps(link.kbps);
        row.clients = link.clients == 1 ? QStringLiteral("1 client")
                                        : QStringLiteral("%1 clients").arg(link.clients);
        row.dropped = QStringLiteral("%1 dropped").arg(link.dropped);
        row.skipped = QStringLiteral("%1 skipped").arg(link.skipped);
        row.active = link.clients > 0;
        row.stateText = row.active ? QStringLiteral("LIVE") : QStringLiteral("IDLE");
        rows.append(row);
    }
    m_linkSenders->setRows(rows);
    emit linkChanged();
}

QString StatsBridge::linkHealth(const LinkReceiverModel::Row &row)
{
    // The live state decides first: a dead or errored link is never "Good", however good
    // its last window looked. The window keeps the last 300 frames through a drop.
    if (row.state == QLatin1String("error"))
        return QStringLiteral("error");
    if (row.state == QLatin1String("offline"))
        return QStringLiteral("offline");
    if (!row.hasData)
        return QStringLiteral("nodata");
    // Only measures that exist can make a link bad: a hardware stream may have
    // no decode times, and then decode cannot downgrade it.
    const bool hasDecode = row.decodes > 0;
    if (row.lossPermille > kLinkWarnLossPermille || row.latePermille > kLinkWarnLatePermille
        || (hasDecode && row.decodeP95 > kLinkWarnDecodeP95Ms)) {
        return QStringLiteral("bad");
    }
    if (row.lossPermille > kLinkGoodLossPermille || row.latePermille > kLinkGoodLatePermille
        || (hasDecode && row.decodeP95 > kLinkGoodDecodeP95Ms)) {
        return QStringLiteral("warn");
    }
    return QStringLiteral("ok");
}

QString StatsBridge::linkHealthText(const QString &health)
{
    if (health == QLatin1String("ok"))
        return QStringLiteral("Good");
    if (health == QLatin1String("warn"))
        return QStringLiteral("Warn");
    if (health == QLatin1String("bad"))
        return QStringLiteral("Poor");
    if (health == QLatin1String("error"))
        return QStringLiteral("Error");
    if (health == QLatin1String("offline"))
        return QStringLiteral("Disconnected");
    return QStringLiteral("No data");
}

void StatsBridge::pushSample(const Sample &sample)
{
    m_ring[m_head] = sample;
    m_head = (m_head + 1) % kCapacity;
    m_count = std::min(m_count + 1, kCapacity);
}

void StatsBridge::updateStatRows()
{
    const bool have = m_haveSample;
    const Sample &s = m_latest;

    // Rendering ------------------------------------------------------------
    if (!have) {
        m_renderingRows->clearValues();
    } else {
        m_renderingRows->setRow(QStringLiteral("fps"), QString::number(s.fps, 'f', 1),
                                QStringLiteral("fps"),
                                s.fps > 0.0 ? QStringLiteral("ok") : QStringLiteral("idle"),
                                -1.0, QString());

        m_renderingRows->setRow(QStringLiteral("frame_interval"),
                                QString::number(s.frameIntervalMs, 'f', 1),
                                QStringLiteral("ms"), QStringLiteral("none"), -1.0,
                                QString());

        const double budget = s.frameIntervalMs;
        const double fraction = budget > 0.0 ? s.renderMs / budget : -1.0;
        m_renderingRows->setRow(
            QStringLiteral("frame_time"), QString::number(s.renderMs, 'f', 2),
            QStringLiteral("ms"), statusForFraction(fraction, 0.7, 1.0), fraction,
            budget > 0.0 ? QStringLiteral("of %1 ms observed interval")
                               .arg(budget, 0, 'f', 1)
                         : QString());

        const double worst = s.maxFrameMs;
        const QString worstStatus =
            budget <= 0.0 ? QStringLiteral("none")
                          : (worst > budget * 1.5 ? QStringLiteral("bad")
                                                  : (worst > budget ? QStringLiteral("warn")
                                                                    : QStringLiteral("ok")));
        m_renderingRows->setRow(QStringLiteral("max_frame"),
                                QString::number(worst, 'f', 2), QStringLiteral("ms"),
                                worstStatus, -1.0, QStringLiteral("last second"));

        m_renderingRows->setRow(QStringLiteral("lagged"),
                                formatCount(s.laggedFrames), QString(),
                                s.laggedFrames > 0 ? QStringLiteral("warn")
                                                   : QStringLiteral("ok"),
                                -1.0, QStringLiteral("since engine start"));

        m_renderingRows->setRow(QStringLiteral("dropped"),
                                formatCount(s.skippedFrames), QString(),
                                s.skippedFrames > 0 ? QStringLiteral("warn")
                                                    : QStringLiteral("ok"),
                                -1.0, QStringLiteral("pipeline counter since start"));

        m_renderingRows->setText(QStringLiteral("renderer"),
                                 m_engine != nullptr ? m_engine->renderer() : QString(),
                                 QString());

        m_renderingRows->setRow(
            QStringLiteral("gpu_pass"),
            s.gpuValid ? QString::number(s.gpuMs, 'f', 3)
                       : s.gpuTimestamps ? QStringLiteral("n/a")
                                         : QStringLiteral("n/a (timestamps off)"),
            s.gpuValid ? QStringLiteral("ms") : QString(),
            s.gpuValid ? QStringLiteral("none") : QStringLiteral("idle"), -1.0,
            s.gpuValid ? QString()
                       : s.gpuTimestamps
                             ? QStringLiteral("no reading yet (first composed frame)")
                             : QStringLiteral("GPU pass timestamps are off while the Stats and "
                                              "Performance docks are closed"));

        m_renderingRows->setRow(QStringLiteral("gpu_wait"),
                                QString::number(s.gpuWaitMs, 'f', 2),
                                QStringLiteral("ms"), QStringLiteral("none"), -1.0,
                                QStringLiteral("read-back wait"));

        m_renderingRows->setRow(QStringLiteral("gpu_stalls"),
                                formatCount(s.gpuStalls), QString(),
                                s.gpuStalls > 0 ? QStringLiteral("warn")
                                                : QStringLiteral("ok"),
                                -1.0, QStringLiteral("since engine start"));
    }

    // Ferrous Studio -------------------------------------------------------
    if (!have || !s.systemPresent) {
        m_studioRows->clearValues();
        m_systemRows->clearValues();
    } else {
        const double cores = s.cores > 0.0 ? s.cores : 1.0;
        const double procAllCores = s.procCpu >= 0.0 ? s.procCpu / cores : -1.0;
        m_studioRows->setRow(
            QStringLiteral("proc_cpu"),
            procAllCores >= 0.0 ? QString::number(procAllCores, 'f', 1) : QStringLiteral("n/a"),
            procAllCores >= 0.0 ? QStringLiteral("%") : QString(),
            statusForFraction(procAllCores / 100.0, 0.5, 0.8),
            procAllCores >= 0.0 ? procAllCores / 100.0 : -1.0,
            s.procCpu >= 0.0 ? QStringLiteral("%1 % of one core").arg(s.procCpu, 0, 'f', 0)
                             : QString());

        m_studioRows->setRow(
            QStringLiteral("proc_gpu"),
            s.procGpu >= 0.0 ? QString::number(s.procGpu, 'f', 0) : QStringLiteral("n/a"),
            s.procGpu >= 0.0 ? QStringLiteral("%") : QString(),
            statusForFraction(s.procGpu / 100.0, 0.8, 0.95),
            s.procGpu >= 0.0 ? s.procGpu / 100.0 : -1.0,
            QStringLiteral("busiest engine"));

        const double memFraction =
            (s.procMemBytes >= 0.0 && s.sysMemTotal > 0.0) ? s.procMemBytes / s.sysMemTotal : -1.0;
        m_studioRows->setRow(
            QStringLiteral("proc_mem"),
            s.procMemBytes >= 0.0 ? formatBytes(s.procMemBytes) : QStringLiteral("n/a"),
            QString(), memFraction >= 0.0 ? QStringLiteral("none") : QStringLiteral("idle"),
            memFraction, memFraction >= 0.0 ? QStringLiteral("%1 % of system memory")
                                                  .arg(memFraction * 100.0, 0, 'f', 1)
                                            : QString());

        m_studioRows->setText(QStringLiteral("proc_vram"),
                              s.procVram >= 0.0 ? formatBytes(s.procVram) : QStringLiteral("n/a"),
                              QString(), QString());

        // System -----------------------------------------------------------
        m_systemRows->setRow(
            QStringLiteral("sys_cpu"),
            s.sysCpu >= 0.0 ? QString::number(s.sysCpu, 'f', 1) : QStringLiteral("n/a"),
            s.sysCpu >= 0.0 ? QStringLiteral("%") : QString(),
            statusForFraction(s.sysCpu / 100.0, 0.7, 0.9),
            s.sysCpu >= 0.0 ? s.sysCpu / 100.0 : -1.0,
            QStringLiteral("%1 threads").arg(static_cast<int>(s.cores)));

        const double memPct = (s.sysMemUsed >= 0.0 && s.sysMemTotal > 0.0)
                                  ? s.sysMemUsed / s.sysMemTotal * 100.0
                                  : -1.0;
        m_systemRows->setRow(
            QStringLiteral("sys_mem"),
            memPct >= 0.0 ? QString::number(memPct, 'f', 0) : QStringLiteral("n/a"),
            memPct >= 0.0 ? QStringLiteral("%") : QString(),
            statusForFraction(memPct / 100.0, 0.8, 0.92),
            memPct >= 0.0 ? memPct / 100.0 : -1.0,
            memPct >= 0.0 ? QStringLiteral("%1 of %2")
                                .arg(formatBytes(s.sysMemUsed), formatBytes(s.sysMemTotal))
                          : QString());

        m_systemRows->setRow(
            QStringLiteral("gpu"),
            s.sysGpu >= 0.0 ? QString::number(s.sysGpu, 'f', 0) : QStringLiteral("n/a"),
            s.sysGpu >= 0.0 ? QStringLiteral("%") : QString(),
            statusForFraction(s.sysGpu / 100.0, 0.8, 0.95),
            s.sysGpu >= 0.0 ? s.sysGpu / 100.0 : -1.0,
            QStringLiteral("busiest engine"));

        m_systemRows->setText(QStringLiteral("vram_used"),
                              s.vramUsed >= 0.0 ? formatBytes(s.vramUsed)
                                               : QStringLiteral("n/a"),
                              QString(), QStringLiteral("system-wide, dedicated"));

        m_systemRows->setText(QStringLiteral("disk_free"),
                              s.diskFree >= 0.0 ? formatBytes(s.diskFree)
                                               : QStringLiteral("unknown"),
                              QString(), QStringLiteral("recordings drive"));

        m_systemRows->setText(
            QStringLiteral("scene_count"),
            QString::number(m_engine != nullptr ? m_engine->sceneCount() : 0), QString(),
            QString());
    }

    // Encoder --------------------------------------------------------------
    if (!have) {
        m_encoderRows->clearValues();
    } else {
        // `encode_ms` is the engine's EMA of one frame's encode submission (null while nothing
        // runs). Read from the parsed encoder info so there is exactly one source per poll.
        const double encodeMs = m_encoderInfo.value(QStringLiteral("encodeMs"), -1.0).toDouble();
        m_encoderRows->setRow(
            QStringLiteral("encode"),
            encodeMs >= 0.0 ? QString::number(encodeMs, 'f', 2) : QStringLiteral("n/a"),
            encodeMs >= 0.0 ? QStringLiteral("ms") : QString(),
            encodeMs >= 0.0 ? QStringLiteral("none") : QStringLiteral("idle"), -1.0,
            encodeMs >= 0.0
                ? QStringLiteral("per frame, EMA of the output's encoder submission")
                : QStringLiteral("no output running"));
        m_encoderRows->setText(QStringLiteral("encoder_sessions"),
                               formatCount(s.encoderSessions), QString(),
                               QStringLiteral("live NVENC sessions"));
        m_encoderRows->setText(QStringLiteral("encoder_groups"),
                               formatCount(s.encoderGroups), QString(),
                               QStringLiteral("shared conversion rings"));
        m_encoderRows->setText(QStringLiteral("encoder_consumers"),
                               formatCount(s.encoderConsumers), QString(),
                               QStringLiteral("outputs on those rings"));
        m_encoderRows->setRow(QStringLiteral("encoder_conversions"),
                              QString::number(s.encoderConversionsPerFrame, 'f', 2),
                              QStringLiteral("/ frame"), QStringLiteral("none"), -1.0,
                              QStringLiteral("BGRA -> NV12 conversions"));
        m_encoderRows->setRow(QStringLiteral("encoder_drops"),
                              formatCount(s.encoderDrops), QString(),
                              s.encoderDrops > 0 ? QStringLiteral("warn")
                                                 : QStringLiteral("ok"),
                              -1.0, QStringLiteral("since engine start"));
        m_encoderRows->setText(QStringLiteral("vram_encoder"), formatBytes(s.vramEncoder),
                               QString(), QStringLiteral("encoder ring slots"));
        m_encoderRows->setText(QStringLiteral("vram_nv12"), formatBytes(s.vramNv12),
                               QString(), QStringLiteral("NV12 staging"));
        m_encoderRows->setText(QStringLiteral("vram_spare"), formatBytes(s.vramSpare),
                               QString(), QStringLiteral("writer slot pool"));
        m_encoderRows->setText(QStringLiteral("vram_total"), formatBytes(s.vramTotal),
                               QString(), QStringLiteral("compositor + encoder + NV12"));
    }

    // Outputs --------------------------------------------------------------
    auto setOutput = [this](const char *rowId, const char *slotId) {
        const OutputSlot slot = m_outputSlots.value(QLatin1String(slotId));
        QString value = stateText(slot.state);
        QString note;
        if (slot.active) {
            QStringList parts;
            parts << formatElapsed(slot.elapsedSecs);
            if (slot.bitrateKbps > 0.0)
                parts << QStringLiteral("%1 kbps").arg(slot.bitrateKbps, 0, 'f', 0);
            if (slot.speed > 0.0)
                parts << QStringLiteral("%1×").arg(slot.speed, 0, 'f', 2);
            if (slot.skipped > 0)
                parts << QStringLiteral("%1 skipped").arg(slot.skipped);
            note = parts.join(QStringLiteral(" · "));
        }
        if (!slot.error.isEmpty())
            note = slot.error;
        if (slot.reconnecting && !slot.active)
            value = QStringLiteral("RECONNECTING");
        QString status = QStringLiteral("idle");
        if (slot.active)
            status = QStringLiteral("ok");
        else if (slot.state == QLatin1String("failed"))
            status = QStringLiteral("bad");
        else if (slot.reconnecting || slot.state == QLatin1String("starting")
                 || slot.state == QLatin1String("stopping"))
            status = QStringLiteral("warn");
        m_outputStatRows->setRow(QLatin1String(rowId), value, QString(), status, -1.0, note);
    };
    setOutput("out_record", "record");
    setOutput("out_stream", "stream");
    setOutput("out_replay", "replay");
    setOutput("out_vcam", "vcam");
}

void StatsBridge::updateOutputRows()
{
    QVector<OutputRowModel::Row> rows;
    rows.reserve(4 + m_destinations.size() + m_links.size());

    auto outputRow = [this, &rows](const char *slotId, const char *label) {
        const OutputSlot slot = m_outputSlots.value(QLatin1String(slotId));
        OutputRowModel::Row row;
        row.id = QLatin1String("output:") + QLatin1String(slotId);
        row.label = QString::fromLatin1(label);
        row.kind = QStringLiteral("output");
        row.state = slot.state;
        row.stateText = stateText(slot.state);
        row.active = slot.active;
        if (slot.reconnecting && !slot.active)
            row.stateText = QStringLiteral("RECONNECTING");
        row.timeText = slot.active ? formatElapsed(slot.elapsedSecs) : QStringLiteral("—");
        row.bitrateText = slot.active && slot.bitrateKbps > 0.0
                              ? QStringLiteral("%1 kbps").arg(slot.bitrateKbps, 0, 'f', 0)
                              : QStringLiteral("—");
        row.skippedText = slot.active ? formatCount(slot.skipped) : QStringLiteral("—");
        row.speedText = slot.active && slot.speed > 0.0
                            ? QStringLiteral("%1×").arg(slot.speed, 0, 'f', 2)
                            : QStringLiteral("—");
        row.errorText = slot.error;
        rows.append(row);
    };
    outputRow("record", "Recording");
    outputRow("stream", "Stream");
    outputRow("replay", "Replay buffer");
    outputRow("vcam", "Virtual camera");

    for (const Destination &destination : m_destinations) {
        OutputRowModel::Row row;
        row.id = QStringLiteral("destination:") + destination.name;
        row.label = destination.name;
        row.kind = QStringLiteral("destination");
        row.state = destination.live ? QStringLiteral("running")
                                     : (destination.reconnecting ? QStringLiteral("reconnecting")
                                                                 : QStringLiteral("stopped"));
        row.stateText = destination.live ? QStringLiteral("LIVE")
                                         : (destination.reconnecting
                                                ? QStringLiteral("RECONNECTING")
                                                : QStringLiteral("DOWN"));
        row.active = destination.live;
        row.timeText = QStringLiteral("—");
        row.bitrateText = QStringLiteral("%1 kbps").arg(destination.kbps, 0, 'f', 0);
        row.skippedText = formatCount(destination.skipped);
        row.speedText = QStringLiteral("—");
        rows.append(row);
    }

    for (const LinkSlot &link : m_links) {
        OutputRowModel::Row row;
        row.id = QStringLiteral("link:") + link.name + QLatin1Char(':')
                 + QString::number(link.port);
        row.label = QStringLiteral("%1 :%2").arg(link.name).arg(link.port);
        row.kind = QStringLiteral("link");
        row.state = link.clients > 0 ? QStringLiteral("running") : QStringLiteral("stopped");
        row.stateText = link.clients > 0 ? QStringLiteral("LIVE") : QStringLiteral("IDLE");
        row.active = link.clients > 0;
        row.timeText = QStringLiteral("%1 rx").arg(link.clients);
        row.bitrateText = QStringLiteral("%1 Mbps").arg(link.kbps / 1000.0, 0, 'f', 1);
        row.skippedText = QStringLiteral("%1 dropped").arg(link.dropped);
        row.speedText = QStringLiteral("%1 skipped").arg(link.skipped);
        rows.append(row);
    }

    m_outputs->setRows(rows);
}

void StatsBridge::rebuildSeries()
{
    auto collect = [this](double (*getter)(const Sample &)) {
        QVariantList values;
        values.reserve(m_count);
        for (int i = 0; i < m_count; ++i)
            values.append(getter(sampleAt(i)));
        return values;
    };
    auto collectFrame = [this](double Sample::*member) {
        QVariantList values;
        values.reserve(m_count);
        for (int i = 0; i < m_count; ++i)
            values.append(sampleAt(i).*member);
        return values;
    };

    struct SeriesDef {
        const char *id;
        const char *label;
        const char *unit;
        const char *colorKey;
        QVariantList values;
    };

    const QVariantList cpu = collect([](const Sample &s) { return s.sysCpu; });
    const QVariantList procCpu = collect([](const Sample &s) {
        return s.cores > 0.0 && s.procCpu >= 0.0 ? s.procCpu / s.cores : s.procCpu;
    });
    const QVariantList gpu = collect([](const Sample &s) { return s.sysGpu; });
    const QVariantList frameMs = collectFrame(&Sample::renderMs);
    const QVariantList gpuMs = collectFrame(&Sample::gpuMs);

    const SeriesDef defs[] = {
        {"cpu", "System CPU", "%", "accent", cpu},
        {"processCpu", "Process CPU", "%", "accent2", procCpu},
        {"gpu", "GPU", "%", "ok", gpu},
        {"frameMs", "Frame time", "ms", "warn", frameMs},
        {"gpuMs", "GPU time", "ms", "muted", gpuMs},
    };

    QVariantList series;
    series.reserve(static_cast<int>(std::size(defs)));
    for (const SeriesDef &def : defs) {
        double peak = 0.0;
        double last = -1.0;
        bool hasValue = false;
        for (const QVariant &value : def.values) {
            const double v = value.toDouble();
            if (v < 0.0)
                continue;
            hasValue = true;
            peak = std::max(peak, v);
            last = v;
        }
        QVariantMap entry;
        entry.insert(QStringLiteral("id"), QString::fromLatin1(def.id));
        entry.insert(QStringLiteral("label"), QString::fromLatin1(def.label));
        entry.insert(QStringLiteral("unit"), QString::fromLatin1(def.unit));
        entry.insert(QStringLiteral("colorKey"), QString::fromLatin1(def.colorKey));
        entry.insert(QStringLiteral("values"), def.values);
        entry.insert(QStringLiteral("max"), niceMax(peak));
        entry.insert(QStringLiteral("last"), last);
        entry.insert(QStringLiteral("valid"), hasValue);
        series.append(entry);
    }
    m_graphSeries = series;
    emit graphSeriesChanged();
}

void StatsBridge::rebuildStageCosts()
{
    struct StageDef {
        const char *id;
        const char *label;
        double perFrame;
    };
    const StageDef defs[] = {
        {"compose", "Compose passes", m_latest.composePerFrame},
        {"filter", "Filter passes", m_latest.filterPerFrame},
        {"nv12", "NV12 conversions", m_latest.nv12PerFrame},
        {"copies", "Canvas copies", m_latest.copiesPerFrame},
        {"readbacks", "Readbacks", m_latest.readbacksPerFrame},
        {"vp", "Video-processor blits", m_latest.vpBlitsPerFrame},
        {"encode", "Encode submits", m_latest.encodeSubmitsPerFrame},
        {"repeats", "Frame repeats", m_latest.repeatsPerFrame},
        {"skips", "Skipped frames", m_latest.skipsPerFrame},
    };

    double peak = 0.0;
    for (const StageDef &def : defs)
        peak = std::max(peak, def.perFrame);

    QVector<StageCostModel::Row> catalog;
    catalog.reserve(static_cast<int>(std::size(defs)));
    for (const StageDef &def : defs) {
        StageCostModel::Row row;
        row.id = QString::fromLatin1(def.id);
        row.label = QString::fromLatin1(def.label);
        row.perFrame = def.perFrame;
        row.share = peak > 0.0 ? def.perFrame / peak : 0.0;
        catalog.append(row);
    }
    m_stageCosts->setStages(catalog);

    QVector<StageCostModel::Row> ranked = catalog;
    std::stable_sort(ranked.begin(), ranked.end(),
                     [](const StageCostModel::Row &a, const StageCostModel::Row &b) {
                         return a.perFrame > b.perFrame;
                     });
    for (int i = 0; i < ranked.size(); ++i)
        ranked[i].rank = i + 1;
    m_topStages->setStages(ranked);
}

void StatsBridge::setStale(bool stale, const QString &state)
{
    const bool changed = m_stale != stale || m_sampleState != state;
    m_stale = stale;
    m_sampleState = state;
    if (changed)
        emit sampleUpdated();
}

void StatsBridge::setLastError(const QString &error)
{
    if (m_lastError == error) {
        emit statusChanged();
        return;
    }
    m_lastError = error;
    qWarning().noquote() << "[stats]" << error;
    emit statusChanged();
}

void StatsBridge::updateStatus()
{
    QString status;
    if (m_engine == nullptr)
        status = QStringLiteral("stats: no engine bridge");
    else if (!available())
        status = QStringLiteral("stats: FFI unavailable");
    else if (m_visibleDocks.isEmpty())
        status = QStringLiteral("stats: docks closed");
    else if (!m_engine->ready())
        status = QStringLiteral("stats: waiting for the engine");
    else if (m_stale)
        status = QStringLiteral("stats: %1 (stale, keeping the last sample)").arg(m_sampleState);
    else
        status = QStringLiteral("stats: sampling · %1 ms · %2 samples")
                     .arg(kPollMs)
                     .arg(m_count);
    if (status == m_statusText)
        return;
    m_statusText = status;
    emit statusChanged();
}

StatRowModel *StatsBridge::modelForId(const QString &id) const
{
    for (StatRowModel *model : {m_renderingRows, m_studioRows, m_systemRows, m_encoderRows,
                                m_outputStatRows}) {
        if (model->ids().contains(id))
            return model;
    }
    return nullptr;
}

const StatsBridge::Sample &StatsBridge::sampleAt(int index) const
{
    static const Sample empty;
    if (index < 0 || index >= m_count)
        return empty;
    const int start = (m_head - m_count + kCapacity) % kCapacity;
    return m_ring[(start + index) % kCapacity];
}

void StatsBridge::loadVisibility()
{
    QSettings *settings = makeSettings();
    const QStringList hidden = settings->value(QStringLiteral("stats/hidden")).toStringList();
    delete settings;
    applyHidden(hidden);
}

void StatsBridge::persistVisibility()
{
    QStringList hidden;
    for (StatRowModel *model : {m_renderingRows, m_studioRows, m_systemRows, m_encoderRows,
                                m_outputStatRows})
        hidden.append(model->hiddenIds());
    m_hidden = hidden;

    QSettings *settings = makeSettings();
    settings->setValue(QStringLiteral("stats/hidden"), hidden);
    settings->sync();
    delete settings;
}

void StatsBridge::applyHidden(const QStringList &hidden)
{
    m_applyHiddenGuard = true;
    for (StatRowModel *model : {m_renderingRows, m_studioRows, m_systemRows, m_encoderRows,
                                m_outputStatRows}) {
        const QStringList ids = model->ids();
        for (const QString &id : ids)
            model->setVisible(id, !hidden.contains(id));
    }
    m_applyHiddenGuard = false;
    m_hidden = hidden;
    m_groups->refreshVisibility();
}

QSettings *StatsBridge::makeSettings() const
{
    if (!m_storagePath.isEmpty())
        return new QSettings(m_storagePath, QSettings::IniFormat);
    return new QSettings();
}

QString StatsBridge::formatBytes(double bytes)
{
    if (!(bytes >= 0.0) || !std::isfinite(bytes))
        return QStringLiteral("n/a");
    if (bytes >= 1024.0 * 1024.0 * 1024.0)
        return QStringLiteral("%1 GB").arg(bytes / (1024.0 * 1024.0 * 1024.0), 0, 'f', 2);
    if (bytes >= 1024.0 * 1024.0)
        return QStringLiteral("%1 MB").arg(bytes / (1024.0 * 1024.0), 0, 'f', 1);
    if (bytes >= 1024.0)
        return QStringLiteral("%1 KB").arg(bytes / 1024.0, 0, 'f', 1);
    return QStringLiteral("%1 B").arg(bytes, 0, 'f', 0);
}

QString StatsBridge::formatCount(quint64 value)
{
    return QString::number(value);
}

QString StatsBridge::stateText(const QString &state)
{
    if (state == QLatin1String("running"))
        return QStringLiteral("LIVE");
    if (state == QLatin1String("starting"))
        return QStringLiteral("STARTING");
    if (state == QLatin1String("stopping"))
        return QStringLiteral("STOPPING");
    if (state == QLatin1String("failed"))
        return QStringLiteral("FAILED");
    return QStringLiteral("OFF");
}
