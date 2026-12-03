#include "tiktokchatmodel.h"

TikTokChatModel::TikTokChatModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int TikTokChatModel::rowCount(const QModelIndex &parent) const
{
    if (parent.isValid())
        return 0;
    return m_rows.size();
}

QVariant TikTokChatModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid() || index.row() < 0 || index.row() >= m_rows.size())
        return {};
    const Row &row = m_rows.at(index.row());
    switch (role) {
    case KindRole:
        return row.kind;
    case KindLabelRole:
        return row.kindLabel;
    case UserRole:
        return row.user;
    case NicknameRole:
        return row.nickname;
    case TextRole:
        return row.text;
    case GiftRole:
        return row.gift;
    case GiftImageRole:
        return row.giftImage;
    case SummaryRole:
        return row.summary;
    case CountRole:
        return QVariant::fromValue(row.count);
    case TotalRole:
        return QVariant::fromValue(row.total);
    case DiamondsRole:
        return QVariant::fromValue(row.diamonds);
    case AccentRole:
        return row.accent;
    default:
        return {};
    }
}

QHash<int, QByteArray> TikTokChatModel::roleNames() const
{
    return {
        { KindRole, "kind" },
        { KindLabelRole, "kindLabel" },
        { UserRole, "user" },
        { NicknameRole, "nickname" },
        { TextRole, "text" },
        { GiftRole, "gift" },
        { GiftImageRole, "giftImage" },
        { SummaryRole, "summary" },
        { CountRole, "count" },
        { TotalRole, "total" },
        { DiamondsRole, "diamonds" },
        { AccentRole, "accent" },
    };
}

void TikTokChatModel::setMaxRows(int rows)
{
    const int clamped = qBound(20, rows, 5000);
    if (clamped == m_maxRows)
        return;
    m_maxRows = clamped;
    emit maxRowsChanged();

    if (m_rows.size() > m_maxRows) {
        const int excess = m_rows.size() - m_maxRows;
        beginRemoveRows(QModelIndex(), 0, excess - 1);
        m_rows.remove(0, excess);
        endRemoveRows();
        emit countChanged();
    }
}

void TikTokChatModel::append(const Row &row)
{
    if (m_maxRows <= 0)
        return;

    // Bound the feed before inserting: drop the oldest row(s) in one batch so
    // a burst of events cannot grow the model past maxRows.
    const int overflow = m_rows.size() + 1 - m_maxRows;
    if (overflow > 0) {
        beginRemoveRows(QModelIndex(), 0, overflow - 1);
        m_rows.remove(0, overflow);
        endRemoveRows();
    }

    const int position = m_rows.size();
    beginInsertRows(QModelIndex(), position, position);
    m_rows.append(row);
    endInsertRows();
    emit countChanged();
}

void TikTokChatModel::clear()
{
    if (m_rows.isEmpty())
        return;
    beginResetModel();
    m_rows.clear();
    endResetModel();
    emit countChanged();
}

QString TikTokChatModel::summaryAt(int row) const
{
    if (row < 0 || row >= m_rows.size())
        return {};
    return m_rows.at(row).summary;
}
