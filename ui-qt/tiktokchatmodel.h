#pragma once

#include <QAbstractListModel>
#include <QString>
#include <QVector>

// Bounded room-feed model for the TikTok LIVE Chat dock.
//
// The bridge maps every `FT_TIKTOK_EVENT_ROOM` into one row and keeps the
// newest `maxRows` (400 by default). Formatting happens in the bridge, so the
// QML delegate only colours and lays out the summary; gift art URLs and the
// raw fields stay available for a richer delegate later.
//
// Rows are appended in arrival order, so the ListView follows the feed and
// drops the oldest rows from the top. `count` is exposed for the dock status
// line and for the auto-scroll binding.
class TikTokChatModel : public QAbstractListModel
{
    Q_OBJECT
    Q_PROPERTY(int maxRows READ maxRows WRITE setMaxRows NOTIFY maxRowsChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    enum Role {
        KindRole = Qt::UserRole + 1,
        KindLabelRole,
        UserRole,
        NicknameRole,
        TextRole,
        GiftRole,
        GiftImageRole,
        SummaryRole,
        CountRole,
        TotalRole,
        DiamondsRole,
        AccentRole,
    };
    Q_ENUM(Role)

    struct Row {
        QString kind;
        QString kindLabel;
        QString user;
        QString nickname;
        QString text;
        QString gift;
        QString giftImage;
        QString summary;
        quint64 count = 0;
        quint64 total = 0;
        quint64 diamonds = 0;
        bool accent = false;
    };

    explicit TikTokChatModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role = Qt::DisplayRole) const override;
    QHash<int, QByteArray> roleNames() const override;

    int maxRows() const { return m_maxRows; }
    void setMaxRows(int rows);
    int count() const { return m_rows.size(); }

    void append(const Row &row);

    Q_INVOKABLE void clear();
    Q_INVOKABLE QString summaryAt(int row) const;

signals:
    void maxRowsChanged();
    void countChanged();

private:
    QVector<Row> m_rows;
    int m_maxRows = 400;
};
