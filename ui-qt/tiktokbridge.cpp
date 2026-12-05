#include "tiktokbridge.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLocale>
#include <QSaveFile>
#include <QUrl>

#include <cstring>
#include <thread>

namespace {

constexpr const char *kDllName = "ferrous_tiktok_ffi.dll";
constexpr int kPollIntervalMs = 33; // ~30 Hz
constexpr int kPersistDelayMs = 400;
constexpr int kMaxEventsPerPoll = 16;

QString utf8(const char *text)
{
    return text != nullptr ? QString::fromUtf8(text) : QString();
}

QString formatCount(quint64 value)
{
    return QLocale(QLocale::English).toString(static_cast<qulonglong>(value));
}

QString hostOf(const QString &server)
{
    const QUrl url(server);
    if (url.isValid() && !url.host().isEmpty())
        return url.host();
    const int scheme = server.indexOf(QStringLiteral("://"));
    const int slash = server.indexOf(QLatin1Char('/'), scheme >= 0 ? scheme + 3 : 0);
    const QString tail = slash >= 0 ? server.left(slash) : server;
    const int colon = tail.indexOf(QLatin1Char(':'), scheme >= 0 ? scheme + 3 : 0);
    return colon >= 0 ? tail.left(colon) : tail;
}

} // namespace

TikTokBridge::TikTokBridge(QObject *parent)
    : QObject(parent)
{
    connect(&m_pollTimer, &QTimer::timeout, this, &TikTokBridge::poll);
    connect(this, &TikTokBridge::wake, this, &TikTokBridge::poll);
    connect(&m_persistTimer, &QTimer::timeout, this, [this]() { persist(); });
    m_persistTimer.setSingleShot(true);
    m_persistTimer.setInterval(kPersistDelayMs);

    loadLibrary();
}

TikTokBridge::~TikTokBridge()
{
    // Idempotent: main() calls shutdown() after the event loop, the destructor
    // is the safety net. Both run the ABI wait on a worker before the library
    // is released.
    shutdown();
}

void TikTokBridge::loadLibrary()
{
    QStringList candidates;
    const QByteArray env = qgetenv("FERROUS_TIKTOK_DLL");
    if (!env.isEmpty())
        candidates << QString::fromLocal8Bit(env);

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QString::fromLatin1(kDllName));
    candidates << QDir(appDir).filePath(QStringLiteral("../../target/release/")
                                        + QString::fromLatin1(kDllName));
    candidates << QDir(appDir).filePath(QStringLiteral("../../target/debug/")
                                        + QString::fromLatin1(kDllName));
    candidates << QDir::current().filePath(QStringLiteral("target/release/")
                                           + QString::fromLatin1(kDllName));
    candidates.removeDuplicates();

    QStringList attempts;
    for (const QString &candidate : candidates) {
        const QString native = QDir::toNativeSeparators(QDir::cleanPath(candidate));
        auto *library = new QLibrary(native);
        // Keep the module mapped for the process lifetime: a queued wake from a
        // late runtime callback must never jump into an unloaded DLL.
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            attempts << native + QStringLiteral(" (") + library->errorString() + QLatin1Char(')');
            delete library;
            continue;
        }

        m_library = library;
        m_libraryPath = native;
        break;
    }

    if (m_library == nullptr) {
        m_detail = QStringLiteral("ferrous_tiktok_ffi.dll was not found. Looked in:\n")
            + attempts.join(QLatin1Char('\n'))
            + QStringLiteral("\n\nBuild it with: cargo build --release -p ferrous-tiktok-ffi\n"
                             "The dock shows \"TikTok bridge unavailable\" until then.");
        qInfo().noquote() << "[tiktok] bridge unavailable:" << m_detail;
        return;
    }

    m_abiVersion = reinterpret_cast<quint32 (*)()>(
        m_library->resolve("ft_tiktok_abi_version"));
    m_new = reinterpret_cast<FtTikTok *(*)(const char *)>(m_library->resolve("ft_tiktok_new"));
    m_free = reinterpret_cast<void (*)(FtTikTok *)>(m_library->resolve("ft_tiktok_free"));
    m_signIn = reinterpret_cast<qint32 (*)(FtTikTok *)>(m_library->resolve("ft_tiktok_sign_in"));
    m_signOut = reinterpret_cast<qint32 (*)(FtTikTok *)>(m_library->resolve("ft_tiktok_sign_out"));
    m_retry = reinterpret_cast<qint32 (*)(FtTikTok *)>(m_library->resolve("ft_tiktok_retry"));
    m_checkAccount = reinterpret_cast<qint32 (*)(FtTikTok *)>(
        m_library->resolve("ft_tiktok_check_account"));
    m_setEnabled = reinterpret_cast<qint32 (*)(FtTikTok *, bool)>(
        m_library->resolve("ft_tiktok_set_enabled"));
    m_setTitle = reinterpret_cast<qint32 (*)(FtTikTok *, const char *)>(
        m_library->resolve("ft_tiktok_set_title"));
    m_setCategory = reinterpret_cast<qint32 (*)(FtTikTok *, const char *, const char *)>(
        m_library->resolve("ft_tiktok_set_category"));
    m_setCategoryQuery = reinterpret_cast<qint32 (*)(FtTikTok *, const char *)>(
        m_library->resolve("ft_tiktok_set_category_query"));
    m_setMature = reinterpret_cast<qint32 (*)(FtTikTok *, bool)>(
        m_library->resolve("ft_tiktok_set_mature"));
    m_searchCategories = reinterpret_cast<qint32 (*)(FtTikTok *, const char *)>(
        m_library->resolve("ft_tiktok_search_categories"));
    m_goLive = reinterpret_cast<qint32 (*)(FtTikTok *)>(m_library->resolve("ft_tiktok_go_live"));
    m_cancelStart = reinterpret_cast<qint32 (*)(FtTikTok *)>(
        m_library->resolve("ft_tiktok_cancel_start"));
    m_streamStopped = reinterpret_cast<qint32 (*)(FtTikTok *)>(
        m_library->resolve("ft_tiktok_stream_stopped"));
    m_endLive = reinterpret_cast<qint32 (*)(FtTikTok *)>(
        m_library->resolve("ft_tiktok_end_live"));
    m_connectChat = reinterpret_cast<qint32 (*)(FtTikTok *, const char *)>(
        m_library->resolve("ft_tiktok_connect_chat"));
    m_disconnectChat = reinterpret_cast<qint32 (*)(FtTikTok *)>(
        m_library->resolve("ft_tiktok_disconnect_chat"));
    m_shutdown = reinterpret_cast<qint32 (*)(FtTikTok *, quint32)>(
        m_library->resolve("ft_tiktok_shutdown"));
    m_pollEvents = reinterpret_cast<int (*)(FtTikTok *, FtTikTokEvent *, quint32)>(
        m_library->resolve("ft_tiktok_poll_events"));
    m_snapshot = reinterpret_cast<qint32 (*)(FtTikTok *, FtTikTokSnapshot *)>(
        m_library->resolve("ft_tiktok_snapshot"));
    m_snapshotFree = reinterpret_cast<void (*)(FtTikTokSnapshot *)>(
        m_library->resolve("ft_tiktok_snapshot_free"));
    m_eventFree = reinterpret_cast<void (*)(FtTikTokEvent *)>(
        m_library->resolve("ft_tiktok_event_free"));
    m_takeStartResult = reinterpret_cast<int (*)(FtTikTok *, FtTikTokStartResult *)>(
        m_library->resolve("ft_tiktok_take_start_result"));
    m_startResultFree = reinterpret_cast<void (*)(FtTikTokStartResult *)>(
        m_library->resolve("ft_tiktok_start_result_free"));
    m_setNotify = reinterpret_cast<qint32 (*)(FtTikTok *, void (*)(void *), void *)>(
        m_library->resolve("ft_tiktok_set_notify"));
    m_lastErrorFn = reinterpret_cast<qint32 (*)(char *, size_t)>(
        m_library->resolve("ft_tiktok_last_error"));

    const bool complete = m_abiVersion && m_new && m_free && m_signIn && m_signOut && m_retry
        && m_checkAccount && m_setEnabled && m_setTitle && m_setCategory && m_setCategoryQuery
        && m_setMature && m_searchCategories && m_goLive && m_cancelStart && m_streamStopped
        && m_endLive && m_connectChat && m_disconnectChat && m_shutdown && m_pollEvents
        && m_snapshot && m_snapshotFree && m_eventFree && m_takeStartResult && m_startResultFree
        && m_setNotify && m_lastErrorFn;

    if (!complete) {
        m_detail = QStringLiteral("Loaded ") + m_libraryPath
            + QStringLiteral("\nbut the TikTok ABI is incomplete; the dock is disabled.");
        qWarning().noquote() << "[tiktok] ABI incomplete in" << m_libraryPath;
        return;
    }

    const quint32 version = m_abiVersion();
    m_abiVersionText = QStringLiteral("0x%1").arg(version, 8, 16, QLatin1Char('0'));
    if (version != FT_TIKTOK_ABI_VERSION) {
        m_detail = QStringLiteral("Loaded ") + m_libraryPath
            + QStringLiteral("\nABI %1 does not match this shell's %2.")
                  .arg(m_abiVersionText)
                  .arg(QStringLiteral("0x%1").arg(FT_TIKTOK_ABI_VERSION, 8, 16, QLatin1Char('0')));
        qWarning().noquote() << "[tiktok]" << m_detail;
        return;
    }

    qInfo().noquote() << "[tiktok] loaded" << m_libraryPath << "| ABI" << m_abiVersionText;
}

void TikTokBridge::ensureStarted()
{
    if (m_started)
        return;
    m_started = true;
    start();
}
void TikTokBridge::start()
{
    if (m_handle != nullptr || m_library == nullptr || m_shuttingDown)
        return;
    createHandle();
}

void TikTokBridge::createHandle()
{
    loadSettings();

    QJsonObject settings {
        { QStringLiteral("enabled"), m_enabled },
        { QStringLiteral("title"), m_title },
        { QStringLiteral("category_name"), m_categoryName },
        { QStringLiteral("category_id"), m_categoryId },
        { QStringLiteral("mature"), m_mature },
    };
    QJsonObject store {
        { QStringLiteral("kind"),
          m_ephemeralStore ? QStringLiteral("memory") : QStringLiteral("keyring") },
        { QStringLiteral("service"), QStringLiteral("Ferrous Studio") },
        { QStringLiteral("account"), QStringLiteral("streamlabs-tiktok") },
    };
    QJsonObject config { { QStringLiteral("settings"), settings },
                         { QStringLiteral("store"), store } };
    if (!m_sessionPath.isEmpty())
        config.insert(QStringLiteral("session_file"),
                      QDir::toNativeSeparators(m_sessionPath));

    const QByteArray json = QJsonDocument(config).toJson(QJsonDocument::Compact);
    m_handle = m_new(json.constData());
    if (m_handle == nullptr) {
        m_detail = QStringLiteral("ft_tiktok_new() failed: ") + threadError();
        qWarning().noquote() << "[tiktok]" << m_detail;
        return;
    }

    // Rust runtime thread -> queued wake only. No QObject work there.
    const qint32 hook = m_setNotify(m_handle, &TikTokBridge::notifyThunk, this);
    if (hook != FT_OK)
        qWarning() << "[tiktok] set_notify failed:" << hook << threadError();

    m_pollTimer.start(kPollIntervalMs);
    refreshSnapshot();
    qInfo().noquote() << "[tiktok] service handle created | settings"
                      << QDir::toNativeSeparators(m_settingsPath)
                      << "| store" << (m_ephemeralStore ? "memory (evidence run)" : "keyring");
    emit stateChanged();
}

void TikTokBridge::notifyThunk(void *self)
{
    // Rust runtime thread: post, never touch state. The queued signal is
    // delivered on the bridge's (GUI) thread.
    QMetaObject::invokeMethod(static_cast<TikTokBridge *>(self), "wake", Qt::QueuedConnection);
}

void TikTokBridge::poll()
{
    if (m_handle == nullptr || m_shuttingDown || m_pollEvents == nullptr)
        return;

    FtTikTokEvent events[kMaxEventsPerPoll];
    std::memset(events, 0, sizeof events);
    for (FtTikTokEvent &event : events)
        event.struct_size = static_cast<uint32_t>(sizeof(FtTikTokEvent));

    const int count = m_pollEvents(m_handle, events, kMaxEventsPerPoll);
    if (count < 0) {
        qWarning() << "[tiktok] poll_events failed:" << count << threadError();
        return;
    }

    for (int i = 0; i < count; ++i) {
        const FtTikTokEvent &event = events[i];
        switch (event.kind) {
        case FT_TIKTOK_EVENT_STATE:
            applyStateFromEvent(event.state);
            break;
        case FT_TIKTOK_EVENT_LOGIN_URL:
            m_loginUrl = utf8(event.text);
            emit snapshotChanged();
            break;
        case FT_TIKTOK_EVENT_CATEGORIES: {
            QStringList names;
            QStringList ids;
            for (uint32_t c = 0; c < event.category_count; ++c) {
                names << utf8(event.categories[c].name);
                ids << utf8(event.categories[c].id);
            }
            applyCategories(names, ids, utf8(event.text), utf8(event.detail));
            break;
        }
        case FT_TIKTOK_EVENT_LIVE_STARTED:
            m_roomId = utf8(event.detail);
            m_liveStatus = FT_TIKTOK_LIVE_LIVE;
            qInfo().noquote() << "[tiktok] LIVE started, room" << m_roomId;
            m_startResultPending = true;
            takeStartResult();
            break;
        case FT_TIKTOK_EVENT_LIVE_START_FAILED:
            m_liveStatus = FT_TIKTOK_LIVE_ERROR;
            m_liveError = utf8(event.text);
            qWarning().noquote() << "[tiktok] LIVE start failed:" << m_liveError;
            m_startResultPending = true;
            takeStartResult();
            break;
        case FT_TIKTOK_EVENT_START_CANCELLED:
            m_liveStatus = FT_TIKTOK_LIVE_IDLE;
            m_startResultPending = false;
            appendSystemRow(QStringLiteral("system"),
                            QStringLiteral("Room creation cancelled."));
            break;
        case FT_TIKTOK_EVENT_LIVE_ENDED:
            m_roomId.clear();
            if (!utf8(event.text).isEmpty())
                m_liveError = utf8(event.text);
            appendSystemRow(QStringLiteral("system"),
                            QStringLiteral("TikTok LIVE ended."));
            // The room is gone; do not leave the encoder pushing into it.
            if (m_outputActive && m_outputHooks.stop) {
                m_outputHooks.stop();
                setOutputState(m_outputWired, false,
                               QStringLiteral("room ended; stopping the local stream"));
            }
            break;
        case FT_TIKTOK_EVENT_RECOVERED:
            appendSystemRow(QStringLiteral("system"),
                            (event.flags & FT_TIKTOK_EVENT_FLAG_ENDED_ORPHAN)
                                ? QStringLiteral("Closed a room left open by a previous run.")
                                : QStringLiteral("Recovered the room session."));
            break;
        case FT_TIKTOK_EVENT_ROOM:
            handleRoomEvent(event);
            break;
        default:
            break;
        }
        if (m_eventFree != nullptr)
            m_eventFree(&events[i]);
    }

    if (count > 0) {
        // Folded numbers (viewers/likes/diamonds) and the chat counters live on
        // the snapshot, so refresh once per drained batch rather than per event.
        if (m_handle != nullptr)
            refreshSnapshot();
        else
            emit snapshotChanged();
        if (m_startResultPending)
            takeStartResult();
    }
}

void TikTokBridge::handleRoomEvent(const FtTikTokEvent &event)
{
    TikTokChatModel::Row row;
    row.user = utf8(event.user_handle);
    row.nickname = utf8(event.user_nickname);
    row.count = event.count;
    row.total = event.total;
    row.gift = utf8(event.gift_name);
    row.giftImage = utf8(event.gift_image_url);

    const QString who = row.user.isEmpty() ? row.nickname
                                           : QStringLiteral("@") + row.user;
    switch (event.room_kind) {
    case FT_TIKTOK_ROOM_CONNECTED:
        row.kind = QStringLiteral("system");
        row.kindLabel = QStringLiteral("room");
        row.summary = QStringLiteral("Joined the room feed%1")
                          .arg(event.detail ? QStringLiteral(" (") + utf8(event.detail)
                                                  + QLatin1Char(')')
                                            : QString());
        break;
    case FT_TIKTOK_ROOM_WAITING:
        row.kind = QStringLiteral("system");
        row.kindLabel = QStringLiteral("waiting");
        row.summary = QStringLiteral("Waiting for the LIVE to start…");
        break;
    case FT_TIKTOK_ROOM_RECONNECTING:
        row.kind = QStringLiteral("system");
        row.kindLabel = QStringLiteral("reconnecting");
        row.summary = QStringLiteral("Reconnecting (attempt %1, retry in %2 s)…")
                          .arg(formatCount(event.count), formatCount(event.total));
        break;
    case FT_TIKTOK_ROOM_BLOCKED:
        row.kind = QStringLiteral("error");
        row.kindLabel = QStringLiteral("blocked");
        row.summary = QStringLiteral("TikTok refused the feed: %1").arg(utf8(event.text));
        break;
    case FT_TIKTOK_ROOM_ERROR:
        row.kind = QStringLiteral("error");
        row.kindLabel = QStringLiteral("problem");
        row.summary = QStringLiteral("Room feed error: %1").arg(utf8(event.text));
        break;
    case FT_TIKTOK_ROOM_CHAT:
        row.kind = QStringLiteral("chat");
        row.kindLabel = QStringLiteral("chat");
        row.text = utf8(event.text);
        row.summary = QStringLiteral("%1: %2").arg(who, row.text);
        break;
    case FT_TIKTOK_ROOM_GIFT: {
        row.kind = QStringLiteral("gift");
        row.kindLabel = QStringLiteral("gift");
        row.diamonds = event.gift_diamonds;
        const quint64 total = static_cast<quint64>(event.gift_diamonds) * event.count;
        const bool streakDone = (event.flags & FT_TIKTOK_EVENT_FLAG_STREAK_DONE) != 0;
        row.summary = QStringLiteral("%1 sent %2 ×%3")
                          .arg(who, row.gift.isEmpty() ? QStringLiteral("a gift") : row.gift,
                               formatCount(event.count));
        if (total > 0)
            row.summary += QStringLiteral(" · %1 diamonds").arg(formatCount(total));
        if (streakDone)
            row.summary += QStringLiteral(" · combo finished");
        row.accent = true;
        break;
    }
    case FT_TIKTOK_ROOM_LIKE:
        row.kind = QStringLiteral("like");
        row.kindLabel = QStringLiteral("likes");
        row.summary = QStringLiteral("%1 liked the LIVE ×%2")
                          .arg(who.isEmpty() ? QStringLiteral("Someone") : who,
                               formatCount(event.count));
        if (event.total > 0)
            row.summary += QStringLiteral(" · %1 total").arg(formatCount(event.total));
        break;
    case FT_TIKTOK_ROOM_JOIN:
        row.kind = QStringLiteral("join");
        row.kindLabel = QStringLiteral("viewer");
        row.summary = QStringLiteral("%1 joined").arg(who);
        break;
    case FT_TIKTOK_ROOM_FOLLOW:
        row.kind = QStringLiteral("follow");
        row.kindLabel = QStringLiteral("follow");
        row.summary = QStringLiteral("%1 followed").arg(who);
        row.accent = true;
        break;
    case FT_TIKTOK_ROOM_SHARE:
        row.kind = QStringLiteral("share");
        row.kindLabel = QStringLiteral("share");
        row.summary = QStringLiteral("%1 shared the LIVE").arg(who);
        break;
    case FT_TIKTOK_ROOM_VIEWERS:
        row.kind = QStringLiteral("viewers");
        row.kindLabel = QStringLiteral("viewers");
        row.summary = QStringLiteral("%1 watching · %2 total")
                          .arg(formatCount(event.count), formatCount(event.total));
        break;
    case FT_TIKTOK_ROOM_LIVE_ENDED:
        row.kind = QStringLiteral("system");
        row.kindLabel = QStringLiteral("ended");
        row.summary = QStringLiteral("TikTok ended the LIVE.");
        break;
    default:
        return;
    }

    m_chat.append(row);
    emit chatChanged();
}

void TikTokBridge::refreshSnapshot()
{
    if (m_handle == nullptr || m_snapshot == nullptr || m_snapshotFree == nullptr)
        return;
    FtTikTokSnapshot snapshot;
    std::memset(&snapshot, 0, sizeof snapshot);
    snapshot.struct_size = static_cast<uint32_t>(sizeof(FtTikTokSnapshot));
    const qint32 code = m_snapshot(m_handle, &snapshot);
    if (code != FT_OK) {
        m_snapshotFree(&snapshot);
        return;
    }
    applyStateFromEvent(snapshot);
    m_snapshotFree(&snapshot);
    emit snapshotChanged();
}

void TikTokBridge::applyStateFromEvent(const FtTikTokSnapshot &snapshot)
{
    if (snapshot.struct_size != static_cast<uint32_t>(sizeof(FtTikTokSnapshot)))
        return;

    m_accountState = static_cast<int>(snapshot.account_state);
    m_liveStatus = static_cast<int>(snapshot.live_status);
    m_chatStatus = static_cast<int>(snapshot.chat_status);
    m_username = utf8(snapshot.username);
    m_accountError = utf8(snapshot.account_error);
    m_liveError = utf8(snapshot.live_error);
    m_chatProblem = utf8(snapshot.chat_problem);
    m_watching = utf8(snapshot.watching);
    m_loginUrl = utf8(snapshot.login_url);
    m_canBeLive = (snapshot.flags & FT_TIKTOK_FLAG_CAN_BE_LIVE) != 0;
    m_enabled = (snapshot.flags & FT_TIKTOK_FLAG_ENABLED) != 0;
    m_mature = (snapshot.flags & FT_TIKTOK_FLAG_MATURE) != 0;
    m_title = utf8(snapshot.title);
    m_categoryName = utf8(snapshot.category_name);
    m_categoryId = utf8(snapshot.category_id);
    m_viewers = snapshot.chat.viewers;
    m_peak = snapshot.chat.peak;
    m_likes = snapshot.chat.likes;
    m_diamonds = snapshot.chat.diamonds;
    m_follows = static_cast<int>(snapshot.chat.follows);
    m_shares = static_cast<int>(snapshot.chat.shares);
    m_gifts = static_cast<int>(snapshot.chat.gifts);
    m_liveElapsedMs = snapshot.live_elapsed_ms;
    m_droppedEvents = snapshot.dropped_events;

    if (m_categoryQuery.isEmpty() && !m_categoryName.isEmpty())
        m_categoryQuery = m_categoryName;

    // The snapshot also carries the latest search results. Rebuild the QML list
    // only when the set actually changed, so a settings STATE does not clear
    // the suggestion popup the person is looking at.
    if (snapshot.category_count > 0) {
        QStringList names;
        QStringList ids;
        for (uint32_t i = 0; i < snapshot.category_count; ++i) {
            names << utf8(snapshot.categories[i].name);
            ids << utf8(snapshot.categories[i].id);
        }
        bool differs = names.size() != m_categories.size();
        for (int i = 0; !differs && i < names.size(); ++i) {
            const QVariantMap map = m_categories.at(i).toMap();
            differs = map.value(QStringLiteral("name")).toString() != names.at(i)
                || map.value(QStringLiteral("id")).toString() != ids.at(i);
        }
        if (differs)
            applyCategories(names, ids, m_categoryQuery, QString());
    }
}

void TikTokBridge::applyCategories(const QStringList &names, const QStringList &ids,
                                   const QString &query, const QString &error)
{
    m_categories.clear();
    const int count = static_cast<int>(qMin(names.size(), ids.size()));
    for (int i = 0; i < count; ++i) {
        m_categories.append(QVariantMap {
            { QStringLiteral("name"), names.at(i) },
            { QStringLiteral("id"), ids.at(i) },
        });
    }
    m_categoryQuery = query;
    if (!error.isEmpty())
        qWarning().noquote() << "[tiktok] category search failed:" << error;
    emit categoriesChanged();
}

void TikTokBridge::loadSettings()
{
    if (m_settingsPath.isEmpty() || !QFileInfo::exists(m_settingsPath))
        return;
    QFile file(m_settingsPath);
    if (!file.open(QIODevice::ReadOnly)) {
        qWarning().noquote() << "[tiktok] cannot read settings"
                             << QDir::toNativeSeparators(m_settingsPath);
        return;
    }
    const QJsonDocument document = QJsonDocument::fromJson(file.readAll());
    if (!document.isObject())
        return;
    const QJsonObject object = document.object();
    m_enabled = object.value(QStringLiteral("enabled")).toBool(false);
    m_title = object.value(QStringLiteral("title")).toString();
    m_categoryName = object.value(QStringLiteral("category_name")).toString();
    m_categoryId = object.value(QStringLiteral("category_id")).toString();
    m_mature = object.value(QStringLiteral("mature")).toBool(false);
    m_categoryQuery = m_categoryName;
    emit settingsChanged();
    qInfo().noquote() << "[tiktok] settings" << QDir::toNativeSeparators(m_settingsPath)
                      << "| enabled" << m_enabled << "| title" << m_title.size()
                      << "chars | category" << (m_categoryName.isEmpty()
                                                    ? QStringLiteral("(none)")
                                                    : m_categoryName)
                      << "| mature" << m_mature;
}

bool TikTokBridge::persist()
{
    if (m_settingsPath.isEmpty())
        return false;

    const QString dir = QFileInfo(m_settingsPath).absolutePath();
    if (!QDir().mkpath(dir)) {
        setLastError(QStringLiteral("cannot create %1").arg(QDir::toNativeSeparators(dir)));
        return false;
    }

    // Same DockSettings shape the egui shell writes to tiktok.json.
    const QJsonObject document {
        { QStringLiteral("enabled"), m_enabled },
        { QStringLiteral("title"), m_title },
        { QStringLiteral("category_name"), m_categoryName },
        { QStringLiteral("category_id"), m_categoryId },
        { QStringLiteral("mature"), m_mature },
    };
    const QByteArray bytes = QJsonDocument(document).toJson(QJsonDocument::Indented);

    QSaveFile file(m_settingsPath);
    if (!file.open(QIODevice::WriteOnly)) {
        setLastError(QStringLiteral("cannot write %1")
                         .arg(QDir::toNativeSeparators(m_settingsPath)));
        return false;
    }
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        setLastError(QStringLiteral("atomic write failed for %1")
                         .arg(QDir::toNativeSeparators(m_settingsPath)));
        return false;
    }

    m_settingsDirty = false;
    qInfo().noquote() << "[tiktok] settings saved" << QDir::toNativeSeparators(m_settingsPath)
                      << bytes.size() << "bytes";
    return true;
}

void TikTokBridge::schedulePersist()
{
    m_settingsDirty = true;
    m_persistTimer.start();
}

void TikTokBridge::setSettingsPath(const QString &path)
{
    m_settingsPath = QDir::cleanPath(path);
    m_sessionPath = QFileInfo(m_settingsPath).absolutePath()
        + QStringLiteral("/tiktok.session");
    emit stateChanged();
}

void TikTokBridge::setOutputHooks(const OutputHooks &hooks)
{
    m_outputHooks = hooks;
    setOutputState(hooks.start != nullptr, false,
                   hooks.start != nullptr ? QStringLiteral("output FFI ready")
                                          : QStringLiteral("output FFI not wired"));
}

void TikTokBridge::setLastError(const QString &message)
{
    if (m_lastError == message)
        return;
    m_lastError = message;
    qWarning().noquote() << "[tiktok]" << message;
    emit stateChanged();
}

QString TikTokBridge::threadError() const
{
    if (m_lastErrorFn == nullptr)
        return QString();
    char buffer[512] = {};
    m_lastErrorFn(buffer, sizeof buffer);
    return QString::fromUtf8(buffer);
}

bool TikTokBridge::checkCode(qint32 code, const QString &what)
{
    if (code == FT_OK)
        return true;
    const QString message = QStringLiteral("%1 failed (%2)%3")
                                .arg(what)
                                .arg(code)
                                .arg(threadError().isEmpty()
                                         ? QString()
                                         : QStringLiteral(": ") + threadError());
    setLastError(message);
    return false;
}

void TikTokBridge::setOutputState(bool wired, bool active, const QString &status)
{
    const bool changed = m_outputWired != wired || m_outputActive != active
        || m_outputStatus != status;
    m_outputWired = wired;
    m_outputActive = active;
    m_outputStatus = status;
    if (changed)
        emit outputStateChanged();
}

QString TikTokBridge::accountStateText() const
{
    switch (m_accountState) {
    case FT_TIKTOK_ACCOUNT_SIGNED_OUT:
        return QStringLiteral("Not signed in");
    case FT_TIKTOK_ACCOUNT_SIGNING_IN:
        return QStringLiteral("Signing in…");
    case FT_TIKTOK_ACCOUNT_CHECKING:
        return QStringLiteral("Checking account…");
    case FT_TIKTOK_ACCOUNT_READY:
        return m_canBeLive ? QStringLiteral("Signed in")
                           : QStringLiteral("Signed in · LIVE not enabled");
    case FT_TIKTOK_ACCOUNT_FAILED:
        return QStringLiteral("Account check failed");
    case FT_TIKTOK_ACCOUNT_EXPIRED:
        return QStringLiteral("Sign-in expired");
    default:
        return QStringLiteral("Unknown");
    }
}

bool TikTokBridge::signedIn() const
{
    return m_accountState == FT_TIKTOK_ACCOUNT_READY;
}

bool TikTokBridge::needsSignIn() const
{
    return m_accountState == FT_TIKTOK_ACCOUNT_SIGNED_OUT
        || m_accountState == FT_TIKTOK_ACCOUNT_FAILED
        || m_accountState == FT_TIKTOK_ACCOUNT_EXPIRED;
}

QString TikTokBridge::liveStatusText() const
{
    switch (m_liveStatus) {
    case FT_TIKTOK_LIVE_IDLE:
        return QStringLiteral("No LIVE room");
    case FT_TIKTOK_LIVE_STARTING:
        return QStringLiteral("Creating the TikTok LIVE room…");
    case FT_TIKTOK_LIVE_LIVE:
        return QStringLiteral("LIVE room is open");
    case FT_TIKTOK_LIVE_ENDING:
        return QStringLiteral("Ending the LIVE room…");
    case FT_TIKTOK_LIVE_ERROR:
        return QStringLiteral("LIVE room error");
    default:
        return QStringLiteral("Unknown");
    }
}

QString TikTokBridge::chatStatusText() const
{
    switch (m_chatStatus) {
    case FT_TIKTOK_CHAT_OFF:
        return QStringLiteral("Chat off");
    case FT_TIKTOK_CHAT_WAITING:
        return QStringLiteral("Waiting for the LIVE to start");
    case FT_TIKTOK_CHAT_CONNECTING:
        return QStringLiteral("Connecting to the room…");
    case FT_TIKTOK_CHAT_LIVE:
        return m_watching.isEmpty() ? QStringLiteral("Room feed live")
                                    : QStringLiteral("Live · @") + m_watching;
    case FT_TIKTOK_CHAT_RECONNECTING:
        return QStringLiteral("Reconnecting…");
    case FT_TIKTOK_CHAT_PROBLEM:
        return QStringLiteral("Room feed problem");
    default:
        return QStringLiteral("Unknown");
    }
}

void TikTokBridge::appendSystemRow(const QString &kind, const QString &summary)
{
    TikTokChatModel::Row row;
    row.kind = kind;
    row.kindLabel = QStringLiteral("system");
    row.summary = summary;
    m_chat.append(row);
    emit chatChanged();
}

void TikTokBridge::takeStartResult()
{
    if (m_handle == nullptr || m_takeStartResult == nullptr || m_startResultFree == nullptr)
        return;

    FtTikTokStartResult result;
    std::memset(&result, 0, sizeof result);
    result.struct_size = static_cast<uint32_t>(sizeof(FtTikTokStartResult));
    const int ready = m_takeStartResult(m_handle, &result);
    if (ready != 1) {
        if (ready < 0) {
            m_startResultPending = false;
            setLastError(QStringLiteral("take_start_result failed (%1)").arg(ready));
        }
        return;
    }
    m_startResultPending = false;

    if (result.status != FT_TIKTOK_START_OK) {
        const QString error = utf8(result.error);
        m_startResultFree(&result);
        m_liveError = error.isEmpty() ? QStringLiteral("TikTok did not return credentials")
                                      : error;
        qWarning().noquote() << "[tiktok] start result failed:" << m_liveError;
        emit snapshotChanged();
        return;
    }

    const QString server = utf8(result.server);
    // Copy the secret straight into our own buffer; ft_tiktok_start_result_free
    // then wipes the Rust-side key.
    QByteArray secret;
    if (result.key != nullptr)
        secret = QByteArray(result.key, static_cast<int>(std::strlen(result.key)));
    m_startResultFree(&result);

    const QString target = hostOf(server);
    qInfo().noquote() << "[tiktok] start result: server" << (target.isEmpty() ? "(empty)" : target)
                      << "| key" << secret.size() << "bytes (not logged)";

    if (!m_outputHooks.start) {
        secret.fill('\0');
        setOutputState(false, false, QStringLiteral("output FFI not wired: credentials discarded"));
        appendSystemRow(QStringLiteral("system"),
                        QStringLiteral("Room created, but this shell has no stream output FFI; "
                                       "the credentials were discarded."));
        return;
    }

    QString error;
    bool started = false;
    try {
        started = m_outputHooks.start(server, secret, &error);
    } catch (...) {
        error = QStringLiteral("stream output threw");
    }
    secret.fill('\0');
    secret.clear();
    setOutputState(true, started,
                   started ? QStringLiteral("stream starting · %1").arg(target)
                           : QStringLiteral("stream start failed: %1").arg(error));

    if (!started) {
        appendSystemRow(QStringLiteral("error"),
                        QStringLiteral("The room was created but the stream could not start: %1")
                            .arg(error));
        if (m_streamStopped != nullptr && m_handle != nullptr)
            checkCode(m_streamStopped(m_handle), QStringLiteral("stream_stopped"));
        return;
    }

    appendSystemRow(QStringLiteral("system"),
                    QStringLiteral("Room created; server and key handed to the stream output."));
    if (m_chatStatus == FT_TIKTOK_CHAT_OFF && !m_username.isEmpty())
        connectChat(m_username);
}

void TikTokBridge::signIn()
{
    if (m_handle == nullptr)
        return;
    m_loginUrl.clear();
    if (checkCode(m_signIn(m_handle), QStringLiteral("sign_in")))
        qInfo() << "[tiktok] sign-in started; waiting for the browser URL";
}

void TikTokBridge::signOut()
{
    if (m_handle == nullptr)
        return;
    if (checkCode(m_signOut(m_handle), QStringLiteral("sign_out"))) {
        m_loginUrl.clear();
        m_chat.clear();
        qInfo() << "[tiktok] signed out and dropped the stored token";
    }
}

void TikTokBridge::retry()
{
    if (m_handle != nullptr)
        checkCode(m_retry(m_handle), QStringLiteral("retry"));
}

void TikTokBridge::checkAccount()
{
    if (m_handle != nullptr)
        checkCode(m_checkAccount(m_handle), QStringLiteral("check_account"));
}

void TikTokBridge::setEnabled(bool enabled)
{
    if (m_enabled == enabled)
        return;
    m_enabled = enabled;
    emit settingsChanged();
    schedulePersist();
    if (m_handle != nullptr)
        checkCode(m_setEnabled(m_handle, enabled), QStringLiteral("set_enabled"));
}

void TikTokBridge::setTitle(const QString &title)
{
    if (m_title == title)
        return;
    m_title = title;
    emit settingsChanged();
    schedulePersist();
    if (m_handle != nullptr)
        checkCode(m_setTitle(m_handle, title.toUtf8().constData()), QStringLiteral("set_title"));
}

void TikTokBridge::setMature(bool mature)
{
    if (m_mature == mature)
        return;
    m_mature = mature;
    emit settingsChanged();
    schedulePersist();
    if (m_handle != nullptr)
        checkCode(m_setMature(m_handle, mature), QStringLiteral("set_mature"));
}

void TikTokBridge::setCategory(const QString &name, const QString &id)
{
    m_categoryName = name;
    m_categoryId = id;
    m_categoryQuery = name;
    emit settingsChanged();
    emit categoriesChanged();
    schedulePersist();
    if (m_handle != nullptr) {
        checkCode(m_setCategory(m_handle, name.toUtf8().constData(), id.toUtf8().constData()),
                  QStringLiteral("set_category"));
    }
}

void TikTokBridge::setCategoryQuery(const QString &query)
{
    if (m_categoryQuery == query)
        return;
    m_categoryQuery = query;
    // Typed text invalidates an earlier pick, exactly like the egui dock.
    m_categoryName = query;
    m_categoryId.clear();
    emit settingsChanged();
    emit categoriesChanged();
    if (m_handle != nullptr)
        checkCode(m_setCategoryQuery(m_handle, query.toUtf8().constData()),
                  QStringLiteral("set_category_query"));
}

void TikTokBridge::searchCategories(const QString &query)
{
    if (m_handle == nullptr)
        return;
    m_categoryQuery = query;
    emit categoriesChanged();
    checkCode(m_searchCategories(m_handle, query.toUtf8().constData()),
              QStringLiteral("search_categories"));
}

void TikTokBridge::goLive()
{
    if (m_handle == nullptr)
        return;
    if (m_liveStatus == FT_TIKTOK_LIVE_STARTING)
        return;
    m_liveError.clear();
    if (!checkCode(m_goLive(m_handle), QStringLiteral("go_live")))
        return;
    m_liveStatus = FT_TIKTOK_LIVE_STARTING;
    emit snapshotChanged();
    qInfo().noquote() << "[tiktok] go_live requested | title" << m_title.size()
                      << "chars | category"
                      << (m_categoryName.isEmpty() ? QStringLiteral("(Other)") : m_categoryName)
                      << "| mature" << m_mature;
}

void TikTokBridge::cancelStart()
{
    if (m_handle == nullptr)
        return;
    checkCode(m_cancelStart(m_handle), QStringLiteral("cancel_start"));
    m_liveStatus = FT_TIKTOK_LIVE_IDLE;
    emit snapshotChanged();
}

void TikTokBridge::endLive()
{
    if (m_handle == nullptr)
        return;
    bool stoppedOutput = false;
    if (m_outputActive && m_outputHooks.stop) {
        m_outputHooks.stop();
        stoppedOutput = true;
        setOutputState(m_outputWired, false, QStringLiteral("stopping stream…"));
    }
    if (!stoppedOutput && m_streamStopped != nullptr)
        checkCode(m_streamStopped(m_handle), QStringLiteral("stream_stopped"));
    if (!stoppedOutput && m_endLive != nullptr)
        checkCode(m_endLive(m_handle), QStringLiteral("end_live"));
    qInfo() << "[tiktok] end LIVE requested";
}

void TikTokBridge::connectChat(const QString &user)
{
    if (m_handle == nullptr)
        return;
    const QString handle = user.trimmed().isEmpty() ? m_username : user.trimmed();
    if (handle.isEmpty()) {
        setLastError(QStringLiteral("chat: no TikTok @handle to watch"));
        return;
    }
    if (checkCode(m_connectChat(m_handle, handle.toUtf8().constData()),
                  QStringLiteral("connect_chat")))
        qInfo().noquote() << "[tiktok] watching @" << handle;
}

void TikTokBridge::disconnectChat()
{
    if (m_handle != nullptr)
        checkCode(m_disconnectChat(m_handle), QStringLiteral("disconnect_chat"));
}

void TikTokBridge::streamOutputStopped()
{
    setOutputState(m_outputWired, false, QStringLiteral("output stopped"));
    if (m_handle == nullptr)
        return;
    // The stream this room was made for ended (or failed): end the room.
    if (m_streamStopped != nullptr)
        checkCode(m_streamStopped(m_handle), QStringLiteral("stream_stopped"));
    if (m_disconnectChat != nullptr)
        m_disconnectChat(m_handle);
    appendSystemRow(QStringLiteral("system"),
                    QStringLiteral("Stream output stopped; ending the TikTok room."));
    qInfo() << "[tiktok] stream output stopped -> room end";
}

void TikTokBridge::injectDemoFeed()
{
    if (!m_verifyMode)
        return;
    struct Demo {
        const char *kind;
        const char *user;
        const char *text;
        const char *gift;
        quint64 count;
        quint64 total;
        quint64 diamonds;
    };
    const Demo demo[] = {
        { "chat", "pixel_pilot", "that preview looks crisp", nullptr, 0, 0, 0 },
        { "join", "nova_rae", nullptr, nullptr, 0, 0, 0 },
        { "follow", "nova_rae", nullptr, nullptr, 0, 0, 0 },
        { "like", "byte_bard", nullptr, nullptr, 12, 1240, 0 },
        { "gift", "aurora_live", nullptr, "Rose", 3, 0, 10 },
        { "gift", "aurora_live", nullptr, "Galaxy", 1, 0, 1000 },
        { "share", "quiet_kaz", nullptr, nullptr, 0, 0, 0 },
        { "chat", "kit_codes", "what capture card is that?", nullptr, 0, 0, 0 },
        { "viewers", nullptr, nullptr, nullptr, 1842, 9075, 0 },
    };

    for (const Demo &entry : demo) {
        TikTokChatModel::Row row;
        row.kind = QString::fromLatin1(entry.kind);
        row.kindLabel = row.kind;
        row.user = QString::fromLatin1(entry.user);
        row.count = entry.count;
        row.total = entry.total;
        row.diamonds = entry.diamonds;
        row.gift = QString::fromLatin1(entry.gift);
        const QString who = row.user.isEmpty() ? QString() : QStringLiteral("@") + row.user;
        if (row.kind == QLatin1String("chat")) {
            row.text = QString::fromLatin1(entry.text);
            row.summary = who + QStringLiteral(": ") + row.text;
        } else if (row.kind == QLatin1String("gift")) {
            row.accent = true;
            row.summary = QStringLiteral("%1 sent %2 ×%3 · %4 diamonds")
                              .arg(who, row.gift, formatCount(row.count),
                                   formatCount(row.count * row.diamonds));
        } else if (row.kind == QLatin1String("like")) {
            row.summary = QStringLiteral("%1 liked the LIVE ×%2 · %3 total")
                              .arg(who, formatCount(row.count), formatCount(row.total));
        } else if (row.kind == QLatin1String("viewers")) {
            row.summary = QStringLiteral("%1 watching · %2 total")
                              .arg(formatCount(row.count), formatCount(row.total));
        } else if (row.kind == QLatin1String("follow")) {
            row.accent = true;
            row.summary = who + QStringLiteral(" followed");
        } else if (row.kind == QLatin1String("share")) {
            row.summary = who + QStringLiteral(" shared the LIVE");
        } else {
            row.summary = who + QStringLiteral(" joined");
        }
        m_chat.append(row);
    }
    emit chatChanged();
    qInfo() << "[tiktok] injected" << m_chat.count()
            << "test room rows (offline evidence; no service call)";
}

void TikTokBridge::injectDemoCategories(const QString &query)
{
    if (!m_verifyMode)
        return;
    applyCategories({ QStringLiteral("Software"),
                      QStringLiteral("Just Chatting"),
                      QStringLiteral("Music"),
                      QStringLiteral("Gaming"),
                      QStringLiteral("Other") },
                    { QStringLiteral("24412"), QStringLiteral("509659"),
                      QStringLiteral("12345"), QStringLiteral("777"), QString() },
                    query, QString());
    qInfo() << "[tiktok] injected" << m_categories.size()
            << "test category results (offline evidence; no service call)";
}

void TikTokBridge::shutdown()
{
    if (m_shuttingDown)
        return;
    m_shuttingDown = true;
    m_pollTimer.stop();
    m_persistTimer.stop();
    if (m_settingsDirty)
        persist();

    FtTikTok *handle = m_handle;
    m_handle = nullptr;
    if (handle == nullptr)
        return;

    // Stop the wake-up hook first, then run the bounded ABI wait off the GUI
    // thread. The Rust runtime thread is joined by ft_tiktok_free.
    if (m_setNotify != nullptr)
        m_setNotify(handle, nullptr, nullptr);

    const auto shutdownFn = m_shutdown;
    const auto freeFn = m_free;
    qInfo() << "[tiktok] shutting down the service on a worker thread";
    std::thread worker([handle, shutdownFn, freeFn]() {
        if (shutdownFn != nullptr) {
            const qint32 code = shutdownFn(handle, 1500);
            if (code != FT_OK)
                qWarning() << "[tiktok] shutdown returned" << code;
        }
        if (freeFn != nullptr)
            freeFn(handle);
    });
    worker.join();
    qInfo() << "[tiktok] service freed";
}
