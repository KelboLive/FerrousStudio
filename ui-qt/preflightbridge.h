#pragma once

#include <QElapsedTimer>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include <ferrous_preflight.h>

// Qt binding for the Pre-flight checks (`ferrous_preflight_ffi.dll`).
//
// One run starts a worker in the Rust library that checks FFmpeg, its encoders,
// the ingest server, the recording folder and the OBS plugin host. This bridge:
//
//   * builds the config document from the Settings document (ffmpeg path,
//     recording folder, the server's scheme/host/port, video size/fps and the
//     video bitrate) - never a bare patch, never a stream key in a log line;
//   * starts ONE run, polls its bounded event queue at 15 Hz and maps CHECK
//     events onto five fixed rows;
//   * reads the `ferrous.preflight/1` result on DONE and exposes the status,
//     detail, fix text and structured `fix_action` of every check;
//   * frees the handle on DONE/FAILED/CANCELLED and in the destructor.
//
// Fix actions are deliberately safe: `open_settings` only asks the shell to
// open (and focus) a Settings tab; `openFolderForRow` uses the OS shell to show
// the recording folder. The bridge never creates, moves or deletes a file.
class EngineBridge;
class ConfigBridge;

class PreflightBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(int pollHz READ pollHz CONSTANT)

    // ---- run --------------------------------------------------------------
    // idle | running | done | failed | cancelled
    Q_PROPERTY(QString state READ state NOTIFY runChanged)
    Q_PROPERTY(bool running READ running NOTIFY runChanged)
    // pending | ok | warn | fail
    Q_PROPERTY(QString verdict READ verdict NOTIFY resultChanged)
    Q_PROPERTY(QVariantMap summary READ summary NOTIFY resultChanged)
    Q_PROPERTY(int elapsedMs READ elapsedMs NOTIFY resultChanged)
    Q_PROPERTY(QVariantList rows READ rows NOTIFY rowsChanged)
    Q_PROPERTY(QString configSummary READ configSummary NOTIFY runChanged)
    Q_PROPERTY(QString errorText READ errorText NOTIFY runChanged)
    Q_PROPERTY(bool handleLive READ handleLive NOTIFY runChanged)
    Q_PROPERTY(int droppedEvents READ droppedEvents NOTIFY runChanged)

    // ---- startup media gate (FFmpeg + encoders only) ----------------------
    // The dialog run above checks five things and a second run would be
    // wasteful at startup; this is a separate, smaller run with the same
    // library. `recheckMedia()` runs only `ffmpeg` + `encoders` on the worker
    // and caches the verdict. ControlsBridge gates every output start on it.
    //
    // `mediaReady` is true until a completed check finds a blocking problem, so
    // a missing Pre-flight DLL (mediaChecked == false) never blocks recording.
    // A WARN is never blocking: a build without NVENC still records on libx264.
    Q_PROPERTY(bool mediaChecking READ mediaChecking NOTIFY mediaChanged)
    Q_PROPERTY(bool mediaChecked READ mediaChecked NOTIFY mediaChanged)
    Q_PROPERTY(bool mediaReady READ mediaReady NOTIFY mediaChanged)
    Q_PROPERTY(QString mediaProblem READ mediaProblem NOTIFY mediaChanged)
    Q_PROPERTY(QString mediaDetail READ mediaDetail NOTIFY mediaChanged)
    Q_PROPERTY(QString mediaFfmpegPath READ mediaFfmpegPath NOTIFY mediaChanged)
    Q_PROPERTY(QString mediaResolvedPath READ mediaResolvedPath NOTIFY mediaChanged)
    // The video encoders this FFmpeg build actually exposes, as {value, name}, for the Settings
    // picker. Empty until the media gate has run (the field then stays a text field).
    Q_PROPERTY(QVariantList encoderChoices READ encoderChoices NOTIFY mediaChanged)
    Q_PROPERTY(int mediaCheckId READ mediaCheckId NOTIFY mediaChanged)
    Q_PROPERTY(int mediaRuns READ mediaRuns NOTIFY mediaChanged)

public:
    explicit PreflightBridge(EngineBridge *engine, ConfigBridge *config,
                             QObject *parent = nullptr);
    ~PreflightBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }
    int pollHz() const { return 15; }

    QString state() const { return m_state; }
    bool running() const { return m_handle != nullptr; }
    QString verdict() const { return m_verdict; }
    QVariantMap summary() const { return m_summary; }
    int elapsedMs() const { return m_elapsedMs; }
    QVariantList rows() const { return m_rows; }
    QString configSummary() const { return m_configSummary; }
    QString errorText() const { return m_errorText; }
    bool handleLive() const { return m_handle != nullptr; }
    int droppedEvents() const { return m_droppedEvents; }

    bool mediaChecking() const { return m_mediaHandle != nullptr; }
    bool mediaChecked() const { return m_mediaChecked; }
    bool mediaReady() const { return m_mediaReady; }
    QString mediaProblem() const { return m_mediaProblem; }
    QString mediaDetail() const { return m_mediaDetail; }
    QString mediaFfmpegPath() const { return m_mediaFfmpegPath; }
    QString mediaResolvedPath() const { return m_mediaResolvedPath; }
    QVariantList encoderChoices() const { return m_encoderChoices; }
    int mediaCheckId() const { return m_mediaCheckId; }
    int mediaRuns() const { return m_mediaRuns; }
    // The `ffmpeg_path` the next media check would use (live settings first,
    // the edited Settings document as the fallback). Empty = autodetect.
    QString currentMediaPath() const;

    // Opens the dialog / presses Run: reads the current Settings document and
    // starts one run. Refused while a run is already active.
    Q_INVOKABLE bool start();
    // Starts with an explicit document. Used by the dialog's re-run and by
    // --verify (empty string must be rejected by the library).
    Q_INVOKABLE bool startWithConfig(const QString &configJson);
    // Cancels and frees; safe with no run.
    Q_INVOKABLE void stop();

    // Safe fix actions. `openSettings` rows ask Main.qml to select the tab and
    // focus the setting; the disk row may open the recording folder.
    Q_INVOKABLE bool applyFix(int index);
    Q_INVOKABLE bool openFolderForRow(int index);

    // Starts one `ffmpeg` + `encoders` run against the live settings. Called
    // after the engine is ready, after a settings apply that changed the
    // FFmpeg path, and whenever Pre-flight is opened. If a check is already in
    // flight it is re-run when that one finishes (no blocking cancel).
    Q_INVOKABLE bool recheckMedia();
    // Cancels and frees the media run (never waits in the GUI thread for a long
    // time: the library waits at most ~3 s and the commands are killed first).
    Q_INVOKABLE void cancelMediaCheck();
    // The banner's Fix button: the same safe action as the ffmpeg pre-flight
    // row (Settings -> Advanced, focus the FFmpeg path). Emits the two signals
    // the shell already handles.
    Q_INVOKABLE bool applyMediaFix();
    Q_INVOKABLE QString mediaReport() const;

    Q_INVOKABLE QString report() const;
    // The exact config document the run used, for the dialog's "Copy config"
    // detail. The server is reduced to scheme://host:port (never a key).
    Q_INVOKABLE QString configJson() const { return m_lastConfigJson; }

signals:
    void stateChanged();
    void runChanged();
    void rowsChanged();
    void resultChanged();
    void openSettingsRequested(const QString &tab);
    void focusSettingRequested(const QString &path);
    // Media-gate fields (checking/checked/ready/problem/detail/id) changed.
    void mediaChanged();
    // Posted from the Rust notify callback; only wakes the poller.
    void wake();

private slots:
    void poll();
    void pollMedia();

private:
    void loadLibrary();
    void resetRows();
    void handleEvent(const FerrousPreflightEvent &event);
    void finishRun(const QString &state);
    void applyResult(const QString &json);
    void releaseHandle();
    QString buildConfig() const;
    QString describeConfig(const QJsonObject &config) const;
    QString takeError() const;
    static void notifyThunk(void *user);

    // ---- media gate internals ---------------------------------------------
    bool startMediaRun();
    void finishMediaRun(const QString &state, const QString &error);
    void releaseMediaHandle();
    void evaluateMedia(const QJsonObject &root, const QString &configuredPath);
    QString buildMediaConfig() const;
    QString settingsDocument() const;

    EngineBridge *m_engine = nullptr;
    ConfigBridge *m_config = nullptr;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    bool m_abiOk = false;

    quint32 (*m_abiVersionFn)() = nullptr;
    const char *(*m_versionStringFn)() = nullptr;
    const char *(*m_lastErrorFn)() = nullptr;
    void (*m_stringFreeFn)(char *) = nullptr;
    FerrousPreflight *(*m_startFn)(const char *, FerrousPreflightNotifyFn, void *) = nullptr;
    qint32 (*m_pollFn)(FerrousPreflight *, FerrousPreflightEvent *, quint32, quint64 *) = nullptr;
    qint32 (*m_resultFn)(FerrousPreflight *, char **) = nullptr;
    qint32 (*m_cancelFn)(FerrousPreflight *) = nullptr;
    void (*m_freeFn)(FerrousPreflight *) = nullptr;

    QTimer m_pollTimer;
    QElapsedTimer m_clock;
    FerrousPreflight *m_handle = nullptr;
    bool m_freeing = false;

    QString m_state = QStringLiteral("idle");
    QString m_verdict = QStringLiteral("pending");
    QVariantMap m_summary;
    int m_elapsedMs = 0;
    int m_droppedEvents = 0;
    QString m_configSummary;
    QString m_lastConfigJson;
    QString m_errorText;
    QString m_lastConfigSent;
    QVariantList m_rows;

    // Media gate. A separate handle and timer so a dialog run and a gate check
    // never share event queues or row state.
    QTimer m_mediaPollTimer;
    QElapsedTimer m_mediaClock;
    FerrousPreflight *m_mediaHandle = nullptr;
    bool m_mediaFreeing = false;
    bool m_mediaRestart = false;
    bool m_mediaChecked = false;
    bool m_mediaReady = true;
    QString m_mediaState = QStringLiteral("idle");
    QString m_mediaProblem;
    QString m_mediaDetail;
    QString m_mediaError;
    QString m_mediaFfmpegPath;
    QString m_mediaResolvedPath;
    QVariantList m_encoderChoices;
    int m_mediaCheckId = 0;
    int m_mediaRuns = 0;
};
