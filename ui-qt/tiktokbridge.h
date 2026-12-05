#pragma once

#include "tiktokchatmodel.h"

#include <QByteArray>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>

#include <ferrous_tiktok.h>

#include <functional>

// Qt binding for the headless TikTok LIVE service (`ferrous_tiktok_ffi.dll`).
//
// The bridge owns one service handle, created with the persisted `tiktok.json`
// settings and a keyring-backed token store. Rust does the network/login/room
// work on its own Tokio thread; this class only:
//
//   * polls the bounded event queue at ~30 Hz (plus a queued `wake()` posted by
//     the notify thunk), so no QObject is ever touched from the Rust thread;
//   * mirrors `FtTikTokSnapshot` into QML-friendly properties;
//   * maps room events into the bounded `TikTokChatModel`;
//   * writes `tiktok.json` (the `DockSettings` shape) on change;
//   * hands the one-shot start result to the stream output and wipes the RTMP
//     key. The key never enters a property, the chat model, a log line or the
//     settings document.
//
// A missing/incomplete DLL is not fatal: `available` stays false, `detail`
// explains which paths were tried, and the dock renders "TikTok bridge
// unavailable". The shell keeps working (browser/engine behave as before).
class TikTokBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(bool loaded READ loaded NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY stateChanged)
    Q_PROPERTY(QString settingsPath READ settingsPath NOTIFY stateChanged)

    // ---- account ----------------------------------------------------------
    Q_PROPERTY(int accountState READ accountState NOTIFY snapshotChanged)
    Q_PROPERTY(QString accountStateText READ accountStateText NOTIFY snapshotChanged)
    Q_PROPERTY(QString username READ username NOTIFY snapshotChanged)
    Q_PROPERTY(bool signedIn READ signedIn NOTIFY snapshotChanged)
    Q_PROPERTY(bool canBeLive READ canBeLive NOTIFY snapshotChanged)
    Q_PROPERTY(bool signingIn READ signingIn NOTIFY snapshotChanged)
    Q_PROPERTY(bool needsSignIn READ needsSignIn NOTIFY snapshotChanged)
    Q_PROPERTY(QString accountError READ accountError NOTIFY snapshotChanged)
    Q_PROPERTY(QString loginUrl READ loginUrl NOTIFY snapshotChanged)

    // ---- room settings ----------------------------------------------------
    Q_PROPERTY(bool enabled READ enabled WRITE setEnabled NOTIFY settingsChanged)
    Q_PROPERTY(QString title READ title WRITE setTitle NOTIFY settingsChanged)
    Q_PROPERTY(bool mature READ mature WRITE setMature NOTIFY settingsChanged)
    Q_PROPERTY(QString categoryName READ categoryName NOTIFY snapshotChanged)
    Q_PROPERTY(QString categoryId READ categoryId NOTIFY snapshotChanged)
    Q_PROPERTY(QString categoryQuery READ categoryQuery NOTIFY categoriesChanged)
    Q_PROPERTY(QVariantList categories READ categories NOTIFY categoriesChanged)
    Q_PROPERTY(int categoryCount READ categoryCount NOTIFY categoriesChanged)

    // ---- LIVE room --------------------------------------------------------
    Q_PROPERTY(int liveStatus READ liveStatus NOTIFY snapshotChanged)
    Q_PROPERTY(QString liveStatusText READ liveStatusText NOTIFY snapshotChanged)
    Q_PROPERTY(QString liveError READ liveError NOTIFY snapshotChanged)
    Q_PROPERTY(QString roomId READ roomId NOTIFY snapshotChanged)
    Q_PROPERTY(bool live READ live NOTIFY snapshotChanged)
    Q_PROPERTY(bool startPending READ startPending NOTIFY snapshotChanged)

    // ---- room feed --------------------------------------------------------
    Q_PROPERTY(int chatStatus READ chatStatus NOTIFY snapshotChanged)
    Q_PROPERTY(QString chatStatusText READ chatStatusText NOTIFY snapshotChanged)
    Q_PROPERTY(QString chatProblem READ chatProblem NOTIFY snapshotChanged)
    Q_PROPERTY(QString watching READ watching NOTIFY snapshotChanged)
    Q_PROPERTY(QObject *chatModel READ chatModel CONSTANT)
    Q_PROPERTY(int chatRowCount READ chatRowCount NOTIFY chatChanged)

    // Folded room numbers (FtTikTokChatStats).
    Q_PROPERTY(qulonglong viewers READ viewers NOTIFY snapshotChanged)
    Q_PROPERTY(qulonglong peakViewers READ peakViewers NOTIFY snapshotChanged)
    Q_PROPERTY(qulonglong likes READ likes NOTIFY snapshotChanged)
    Q_PROPERTY(qulonglong diamonds READ diamonds NOTIFY snapshotChanged)
    Q_PROPERTY(int follows READ follows NOTIFY snapshotChanged)
    Q_PROPERTY(int shares READ shares NOTIFY snapshotChanged)
    Q_PROPERTY(int gifts READ gifts NOTIFY snapshotChanged)
    Q_PROPERTY(qulonglong liveElapsedMs READ liveElapsedMs NOTIFY snapshotChanged)
    Q_PROPERTY(int droppedEvents READ droppedEvents NOTIFY snapshotChanged)

    // ---- stream output hand-off -------------------------------------------
    Q_PROPERTY(bool outputWired READ outputWired NOTIFY outputStateChanged)
    Q_PROPERTY(bool outputActive READ outputActive NOTIFY outputStateChanged)
    Q_PROPERTY(QString outputStatus READ outputStatus NOTIFY outputStateChanged)

public:
    // The shell supplies the output side. `start` receives the server and the
    // secret key, copies them into the encoder and must return quickly; the
    // bridge wipes its own key copy as soon as the call returns. `stop` is the
    // matching stream stop. Leave them unset in a shell without an output FFI:
    // the bridge then reports "output FFI not wired" and discards the key.
    struct OutputHooks {
        std::function<bool(const QString &server, const QByteArray &key, QString *error)> start;
        std::function<void()> stop;
    };

    explicit TikTokBridge(QObject *parent = nullptr);
    ~TikTokBridge() override;

    bool available() const { return m_handle != nullptr; }
    bool loaded() const { return m_library != nullptr; }
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString detail() const { return m_detail; }
    QString lastError() const { return m_lastError; }
    QString settingsPath() const { return m_settingsPath; }

    int accountState() const { return m_accountState; }
    QString accountStateText() const;
    QString username() const { return m_username; }
    bool signedIn() const;
    bool canBeLive() const { return m_canBeLive; }
    bool signingIn() const { return m_accountState == 1; }
    bool needsSignIn() const;
    QString accountError() const { return m_accountError; }
    QString loginUrl() const { return m_loginUrl; }

    bool enabled() const { return m_enabled; }
    QString title() const { return m_title; }
    bool mature() const { return m_mature; }
    QString categoryName() const { return m_categoryName; }
    QString categoryId() const { return m_categoryId; }
    QString categoryQuery() const { return m_categoryQuery; }
    QVariantList categories() const { return m_categories; }
    int categoryCount() const { return m_categories.size(); }

    int liveStatus() const { return m_liveStatus; }
    QString liveStatusText() const;
    QString liveError() const { return m_liveError; }
    QString roomId() const { return m_roomId; }
    bool live() const { return m_liveStatus == 2 || m_liveStatus == 3; }
    bool startPending() const { return m_liveStatus == 1; }

    int chatStatus() const { return m_chatStatus; }
    QString chatStatusText() const;
    QString chatProblem() const { return m_chatProblem; }
    QString watching() const { return m_watching; }
    QObject *chatModel() { return &m_chat; }
    int chatRowCount() const { return m_chat.count(); }

    qulonglong viewers() const { return m_viewers; }
    qulonglong peakViewers() const { return m_peak; }
    qulonglong likes() const { return m_likes; }
    qulonglong diamonds() const { return m_diamonds; }
    int follows() const { return m_follows; }
    int shares() const { return m_shares; }
    int gifts() const { return m_gifts; }
    qulonglong liveElapsedMs() const { return m_liveElapsedMs; }
    int droppedEvents() const { return static_cast<int>(m_droppedEvents); }

    bool outputWired() const { return m_outputWired; }
    bool outputActive() const { return m_outputActive; }
    QString outputStatus() const { return m_outputStatus; }

    // Set before start(): settings path, sibling session file and (for
    // evidence runs) an in-memory token store instead of the keyring.
    void setSettingsPath(const QString &path);
    void setEphemeralStore(bool ephemeral) { m_ephemeralStore = ephemeral; }
    void setOutputHooks(const OutputHooks &hooks);
    void setVerifyMode(bool verify) { m_verifyMode = verify; }

    // Creates the service handle from the configured settings path. Called by
    // main() after setSettingsPath()/setEphemeralStore(), so the persisted
    // DockSettings and the session file are part of the initial config.
    void start();
    // Starts the service once, on first need (the dock being opened). The service builds an FFI
    // handle and a Tokio runtime, so a launch that never opens the dock should not pay for it.
    Q_INVOKABLE void ensureStarted();

    // Called from main() after the event loop stops. Blocks the calling thread
    // for the bounded service shutdown, but runs shutdown+free on a worker so
    // the ABI's wait never happens on the Qt GUI thread.
    void shutdown();

    // ---- commands (all non-blocking) --------------------------------------
    Q_INVOKABLE void signIn();
    Q_INVOKABLE void signOut();
    Q_INVOKABLE void retry();
    Q_INVOKABLE void checkAccount();
    Q_INVOKABLE void setEnabled(bool enabled);
    Q_INVOKABLE void setTitle(const QString &title);
    Q_INVOKABLE void setMature(bool mature);
    Q_INVOKABLE void setCategory(const QString &name, const QString &id);
    Q_INVOKABLE void setCategoryQuery(const QString &query);
    Q_INVOKABLE void searchCategories(const QString &query);
    Q_INVOKABLE void goLive();
    Q_INVOKABLE void cancelStart();
    Q_INVOKABLE void endLive();
    Q_INVOKABLE void connectChat(const QString &user);
    Q_INVOKABLE void disconnectChat();
    Q_INVOKABLE bool persist();

    // Engine `output stopped/failed` for the stream this room was made for.
    // main() connects EngineBridge::streamOutputStopped() to this slot.
    Q_INVOKABLE void streamOutputStopped();

    // Offline evidence helpers. They feed the same formatting/mapping code as
    // live events (never the service) and are only invoked by --verify.
    Q_INVOKABLE void injectDemoFeed();
    Q_INVOKABLE void injectDemoCategories(const QString &query);

signals:
    void stateChanged();
    void snapshotChanged();
    void settingsChanged();
    void categoriesChanged();
    void chatChanged();
    void outputStateChanged();

    // Posted from the Rust notify thunk with a queued connection.
    void wake();

private slots:
    void poll();

private:
    void loadLibrary();
    void createHandle();
    void refreshSnapshot();
    void applyStateFromEvent(const FtTikTokSnapshot &snapshot);
    void handleRoomEvent(const FtTikTokEvent &event);
    void schedulePersist();
    void setLastError(const QString &message);
    void setOutputState(bool wired, bool active, const QString &status);
    void takeStartResult();
    void appendSystemRow(const QString &kind, const QString &summary);
    void applyCategories(const QStringList &names, const QStringList &ids,
                         const QString &query, const QString &error);
    void loadSettings();
    bool checkCode(qint32 code, const QString &what);
    QString threadError() const;

    static void notifyThunk(void *self);

    QLibrary *m_library = nullptr;
    FtTikTok *m_handle = nullptr;
    bool m_shuttingDown = false;
    bool m_started = false;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_detail;
    QString m_lastError;
    QString m_settingsPath;
    QString m_sessionPath;
    bool m_ephemeralStore = false;
    bool m_verifyMode = false;

    // Resolved entry points.
    quint32 (*m_abiVersion)() = nullptr;
    FtTikTok *(*m_new)(const char *) = nullptr;
    void (*m_free)(FtTikTok *) = nullptr;
    qint32 (*m_signIn)(FtTikTok *) = nullptr;
    qint32 (*m_signOut)(FtTikTok *) = nullptr;
    qint32 (*m_retry)(FtTikTok *) = nullptr;
    qint32 (*m_checkAccount)(FtTikTok *) = nullptr;
    qint32 (*m_setEnabled)(FtTikTok *, bool) = nullptr;
    qint32 (*m_setTitle)(FtTikTok *, const char *) = nullptr;
    qint32 (*m_setCategory)(FtTikTok *, const char *, const char *) = nullptr;
    qint32 (*m_setCategoryQuery)(FtTikTok *, const char *) = nullptr;
    qint32 (*m_setMature)(FtTikTok *, bool) = nullptr;
    qint32 (*m_searchCategories)(FtTikTok *, const char *) = nullptr;
    qint32 (*m_goLive)(FtTikTok *) = nullptr;
    qint32 (*m_cancelStart)(FtTikTok *) = nullptr;
    qint32 (*m_streamStopped)(FtTikTok *) = nullptr;
    qint32 (*m_endLive)(FtTikTok *) = nullptr;
    qint32 (*m_connectChat)(FtTikTok *, const char *) = nullptr;
    qint32 (*m_disconnectChat)(FtTikTok *) = nullptr;
    qint32 (*m_shutdown)(FtTikTok *, quint32) = nullptr;
    int (*m_pollEvents)(FtTikTok *, FtTikTokEvent *, quint32) = nullptr;
    qint32 (*m_snapshot)(FtTikTok *, FtTikTokSnapshot *) = nullptr;
    void (*m_snapshotFree)(FtTikTokSnapshot *) = nullptr;
    void (*m_eventFree)(FtTikTokEvent *) = nullptr;
    int (*m_takeStartResult)(FtTikTok *, FtTikTokStartResult *) = nullptr;
    void (*m_startResultFree)(FtTikTokStartResult *) = nullptr;
    qint32 (*m_setNotify)(FtTikTok *, void (*)(void *), void *) = nullptr;
    qint32 (*m_lastErrorFn)(char *, size_t) = nullptr;

    QTimer m_pollTimer;
    QTimer m_persistTimer;

    // Snapshot mirror.
    int m_accountState = 0;
    int m_liveStatus = 0;
    int m_chatStatus = 0;
    QString m_username;
    QString m_accountError;
    QString m_loginUrl;
    QString m_liveError;
    QString m_roomId;
    QString m_chatProblem;
    QString m_watching;
    bool m_canBeLive = false;
    bool m_enabled = false;
    bool m_mature = false;
    QString m_title;
    QString m_categoryName;
    QString m_categoryId;
    QString m_categoryQuery;
    QVariantList m_categories;
    quint64 m_viewers = 0;
    quint64 m_peak = 0;
    quint64 m_likes = 0;
    quint64 m_diamonds = 0;
    int m_follows = 0;
    int m_shares = 0;
    int m_gifts = 0;
    quint64 m_liveElapsedMs = 0;
    quint64 m_droppedEvents = 0;

    // Dirty tracking for the debounced settings write.
    bool m_settingsDirty = false;

    // A LIVE_STARTED/_FAILED event was seen but take_start_result was not ready
    // yet; retry on the next poll (the ABI may publish the event first).
    bool m_startResultPending = false;

    // Stream hand-off.
    OutputHooks m_outputHooks;
    bool m_outputWired = false;
    bool m_outputActive = false;
    QString m_outputStatus = QStringLiteral("output FFI not wired");

    TikTokChatModel m_chat;
};
