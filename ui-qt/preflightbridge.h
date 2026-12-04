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
    // Posted from the Rust notify callback; only wakes the poller.
    void wake();

private slots:
    void poll();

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
};
