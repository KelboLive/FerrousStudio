#pragma once

#include <QByteArray>
#include <QElapsedTimer>
#include <QHash>
#include <QJsonArray>
#include <QJsonObject>
#include <QJsonValue>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariant>

#include <ferrous_remote.h>
#include <ferrous_remote_dispatch.h>

class ConfigBridge;
class EngineBridge;

// Remote control: the obs-websocket v5 server for the Qt shell.
//
// Two Rust libraries do the work and this bridge is the only host:
//
//   * `ferrous_remote_ffi.dll` owns the listener, the clients and the bounded
//     table of requests waiting for the shell (5 s reply budget). This bridge
//     loads it with QLibrary (PreventUnloadHint), starts one handle from the
//     Settings `remote.*` values and polls it at 30 Hz.
//   * `ferrous_remote_dispatch_ffi.dll` turns one `{requestType, requestData}`
//     into the `{ok,data}` / `{ok,false,code,comment}` reply obs-websocket
//     expects, asking this bridge for host data through one callback. The same
//     callback answers the change tracker, so the events the shell emits are
//     derived from the same reads as the requests.
//
// The host callback only uses engine paths the Qt shell already has:
//
//   app_version      QCoreApplication::applicationVersion()
//   stats            ferrous_engine_stats_json   (fps/render_ms/lagged_frames)
//   scenes           ferrous_engine_collection_json (cached by EngineBridge)
//   program_scene    the collection's `current` scene
//   studio           constant `{enabled:false, preview:null}`: the Qt shell has
//                    no studio (preview/program) mode. Set/transition fail.
//   audio_inputs     ferrous_audio_state_json (non-destructive; the meter
//                    snapshot stays owned by MixerBridge)
//   outputs          ferrous_outputs_get_json (cached 250 ms)
//   set_program_scene        ferrous_scene_set_current
//   set_scene_item_enabled   ferrous_source_set_visible
//   set_input_source         ferrous_source_update_json(id, {"source": ...})
//   set_input_muted/volume   ferrous_audio_set_muted/_volume
//   set_recording/streaming/replay_buffer, save_replay  the same output calls
//                            the Controls dock uses; success means "accepted"
//   broadcast_custom_event   ferrous_remote_emit("CustomEvent", General)
//
// An op with no shell path (studio mode, preview scene, transition) returns a
// negative callback result, which the dispatcher turns into a 205 with the
// message in `comment`. Nothing is reported as success that did not happen.
//
// The password is read from the settings document, passed to
// `ferrous_remote_start` inside the config JSON and the JSON buffer is zeroed
// after the call. It is never logged, never a QML property and never part of
// `statusText`; only `hasPassword` (a bool) is exposed. `allow_network` needs a
// non-empty password, enforced by the setters and again by the Rust library.
class RemoteBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString dispatchLibraryPath READ dispatchLibraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)

    // ---- live server ------------------------------------------------------
    // absent / stopped / starting / running / failed.
    Q_PROPERTY(QString state READ state NOTIFY stateChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY stateChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY stateChanged)
    Q_PROPERTY(bool enabled READ enabled NOTIFY stateChanged)
    // Configured port; port 0 asks the OS for a free one.
    Q_PROPERTY(int port READ port NOTIFY configChanged)
    // The port the listener actually bound (0 until RUNNING).
    Q_PROPERTY(int boundPort READ boundPort NOTIFY stateChanged)
    Q_PROPERTY(int clients READ clients NOTIFY stateChanged)
    Q_PROPERTY(bool hasPassword READ hasPassword NOTIFY configChanged)
    Q_PROPERTY(bool allowNetwork READ allowNetwork NOTIFY configChanged)
    Q_PROPERTY(bool networkWarning READ networkWarning NOTIFY configChanged)

    // ---- counters / evidence ---------------------------------------------
    Q_PROPERTY(int callCount READ callCount NOTIFY countersChanged)
    Q_PROPERTY(int droppedCalls READ droppedCalls NOTIFY countersChanged)
    Q_PROPERTY(int eventCount READ eventCount NOTIFY countersChanged)
    Q_PROPERTY(QString lastEvents READ lastEvents NOTIFY countersChanged)

public:
    explicit RemoteBridge(EngineBridge *engine, ConfigBridge *config, QObject *parent = nullptr);
    ~RemoteBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString dispatchLibraryPath() const { return m_dispatchLibraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }

    QString state() const { return m_state; }
    QString statusText() const;
    QString lastError() const { return m_lastError; }
    bool enabled() const { return m_enabled; }
    int port() const { return m_port; }
    int boundPort() const { return m_boundPort; }
    int clients() const { return m_clients; }
    bool hasPassword() const;
    bool allowNetwork() const { return m_allowNetwork; }
    bool networkWarning() const { return m_allowNetwork; }

    int callCount() const { return m_callCount; }
    int droppedCalls() const { return m_droppedCalls; }
    int eventCount() const { return m_eventCount; }
    QString lastEvents() const { return m_lastEvents; }

    // Enables/disables the live server and remembers the choice in the settings
    // document. Enabling with network access and no password is refused.
    Q_INVOKABLE bool setEnabled(bool on);
    // 0..65535; 0 = let the OS pick. Restarts a running server on success.
    Q_INVOKABLE bool setPort(int port);
    // Empty leaves the current password alone (the field is masked and never
    // read back). clearPassword() removes it; refused while allow_network is on.
    Q_INVOKABLE bool applyPassword(const QString &password);
    Q_INVOKABLE bool clearPassword();
    Q_INVOKABLE bool setAllowNetwork(bool allow);
    Q_INVOKABLE void stopServer();
    Q_INVOKABLE bool restart();

    // Re-reads `remote.*` from the settings document and applies it. Called on
    // startup and whenever the document changes; also exposed for the UI.
    Q_INVOKABLE void reloadConfig();

    // ---- offline evidence (`--verify` only) --------------------------------
    // Runs one request through the real dispatch FFI and this bridge's host
    // callback, exactly as `pump()` does for a client request, and returns the
    // reply JSON. No socket is needed.
    Q_INVOKABLE QString dispatchForVerify(const QString &requestJson);
    // A password-free state report for the evidence log: never includes the
    // password or anything derived from it.
    Q_INVOKABLE QString verifyReport() const;
    void setVerifyMode(bool verify) { m_verifyMode = verify; }

signals:
    void stateChanged();
    void configChanged();
    void countersChanged();
    // Emitted when allow_network was refused because no password is set.
    void allowNetworkRejected(const QString &reason);

private slots:
    void pump();
    void onConfigFieldChanged(const QString &path);
    void onConfigDocumentChanged();

private:
    using AbiVersionFn = quint32 (*)();
    using VersionStringFn = const char *(*)();
    using LastErrorStringFn = const char *(*)();
    using StringFreeFn = void (*)(char *);
    using StartFn = FerrousRemote *(*)(const char *, FerrousRemoteWakeFn, void *);
    using PollStateFn = qint32 (*)(FerrousRemote *);
    using StatusJsonFn = qint32 (*)(FerrousRemote *, char **);
    using PollCallFn = qint32 (*)(FerrousRemote *, FerrousRemoteCall *, quint32, quint64 *);
    using ReplyFn = qint32 (*)(FerrousRemote *, quint64, const char *);
    using EmitFn = qint32 (*)(FerrousRemote *, const char *, quint64, const char *);
    using StopFn = qint32 (*)(FerrousRemote *);
    using FreeFn = void (*)(FerrousRemote *);
    using DispatchJsonFn = qint32 (*)(const char *, const FerrousRemoteHostCall *, char **);
    using TrackerNewFn = FerrousRemoteTracker *(*)();
    using TrackerPollFn = qint32 (*)(FerrousRemoteTracker *, const FerrousRemoteHostCall *,
                                     char **);
    using TrackerResetFn = void (*)(FerrousRemoteTracker *);
    using TrackerFreeFn = void (*)(FerrousRemoteTracker *);

    static void wakeThunk(void *user);
    static qint32 hostCallThunk(void *user, const char *op, const char *argsJson, char *result,
                                quint32 capacity);

    void loadLibraries();
    bool loadRemote(QStringList *tried);
    bool loadDispatch(QStringList *tried);
    bool startServer();
    void stopServerInternal();
    void refreshStatus();
    void drainCalls();
    void pollTracker();
    void updateState(const QString &state, const QString &error);
    void setError(const QString &text);
    bool writeConfig(const QString &path, const QVariant &value);
    void syncFromConfig();
    bool allowNetworkGuard(QString *reason) const;
    QString takeRemoteError() const;
    QString takeDispatchError() const;

    // Host reads.
    QJsonObject collection() const;
    QJsonArray scenesJson() const;
    QJsonValue programSceneJson() const;
    QJsonArray audioInputsJson();
    QJsonObject outputsJson();
    qint32 handleHostOp(const char *op, const char *argsJson, char *result, quint32 capacity);
    bool resolveAudioId(const QString &name, QString *id) const;
    bool findSceneItem(const QString &scene, qulonglong id, QJsonObject *item) const;
    bool findFirstInputItem(const QString &name, qulonglong *id, QJsonObject *item) const;

    static bool writeJson(char *result, quint32 capacity, const QByteArray &json,
                          QString *error);
    static qint32 writeError(char *result, quint32 capacity, const QString &message);
    static QByteArray jsonText(const QJsonValue &value);
    static QString clip(const QString &text, int limit = 800);

    EngineBridge *m_engine = nullptr;
    ConfigBridge *m_config = nullptr;

    QLibrary *m_library = nullptr;
    QLibrary *m_dispatchLibrary = nullptr;
    QString m_libraryPath;
    QString m_dispatchLibraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    bool m_remoteOk = false;
    bool m_dispatchOk = false;

    AbiVersionFn m_abiVersion = nullptr;
    VersionStringFn m_versionStringFn = nullptr;
    LastErrorStringFn m_lastErrorFn = nullptr;
    StringFreeFn m_stringFree = nullptr;
    StartFn m_start = nullptr;
    PollStateFn m_pollState = nullptr;
    StatusJsonFn m_statusJson = nullptr;
    PollCallFn m_pollCall = nullptr;
    ReplyFn m_reply = nullptr;
    EmitFn m_emit = nullptr;
    StopFn m_stop = nullptr;
    FreeFn m_free = nullptr;

    AbiVersionFn m_dispatchAbiVersion = nullptr;
    VersionStringFn m_dispatchVersionString = nullptr;
    DispatchJsonFn m_dispatchJson = nullptr;
    LastErrorStringFn m_dispatchLastError = nullptr;
    StringFreeFn m_dispatchStringFree = nullptr;
    TrackerNewFn m_trackerNew = nullptr;
    TrackerPollFn m_trackerPoll = nullptr;
    TrackerResetFn m_trackerReset = nullptr;
    TrackerFreeFn m_trackerFree = nullptr;

    FerrousRemote *m_handle = nullptr;
    FerrousRemoteHostCall m_hostCall {};
    FerrousRemoteTracker *m_tracker = nullptr;
    QTimer m_timer;
    int m_tick = 0;

    QString m_state = QStringLiteral("stopped");
    QString m_lastError;
    bool m_enabled = false;
    int m_port = 4455;
    int m_boundPort = 0;
    int m_clients = 0;
    bool m_allowNetwork = false;
    // The live secret. Read from the settings document, handed to
    // ferrous_remote_start, never logged, never a QML property, zeroed on
    // shutdown. m_activePasswordHash is only used to decide a restart and is
    // never exposed either.
    QString m_password;
    int m_activePort = -1;
    bool m_activeAllowNetwork = false;
    QByteArray m_activePasswordHash;

    int m_callCount = 0;
    int m_droppedCalls = 0;
    int m_eventCount = 0;
    QString m_lastEvents;

    // Cached non-destructive snapshots so the 30 Hz tracker does not poll the
    // engine's audio/state JSON (and the recording file size) every tick.
    QByteArray m_audioCacheJson;
    QHash<QString, QString> m_audioIdByName;
    QStringList m_audioIds;
    QElapsedTimer m_audioCacheAge;
    QByteArray m_outputsCacheJson;
    QElapsedTimer m_outputsCacheAge;

    bool m_writingConfig = false;
    bool m_verifyMode = false;
    bool m_verifyPort = false;
};
