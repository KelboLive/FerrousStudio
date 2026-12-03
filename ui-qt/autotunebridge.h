#pragma once

#include <QByteArray>
#include <QElapsedTimer>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include <ferrous_autotune.h>

// Qt binding for the bounded auto-tune sweep (`ferrous_autotune_ffi.dll`).
//
// This is the "Auto-tune this PC" step of the Setup wizard: it recommends an
// encoder configuration for this machine, it never changes a live output. The
// Rust side runs the whole sweep (FFmpeg + NVENC, 30-95 s) on its own worker
// thread and publishes a bounded event queue; this class only:
//
//   * polls `ferrous_autotune_poll_event` from a 30 Hz GUI timer that exists
//     only while a run is active (no second 60 Hz pump);
//   * maps event kinds to `phase` / `progress` / `statusText` (PROBING and
//     PREPARING are indeterminate, ENCODING/MEASURING are determinate,
//     VERIFYING is indeterminate again, DONE/FAILED/CANCELLED are terminal);
//   * parses the `ferrous.autotune/1` result into `result`, a formatted `rows`
//     table, `chosen` and `warnings`;
//   * frees the handle on every terminal event (so the one-run-per-process
//     slot is released) and in the destructor;
//   * builds a settings patch from `chosen` and queues
//     `ferrous_engine_apply_settings_async` - never blocking the GUI thread -
//     then reports the engine's `settings_applied` / `settings_failed` event.
//
// Threading: the notify callback runs on the Rust worker. It does not touch
// any Qt state; it posts a queued invocation of `wake()` (QMetaObject queues
// by receiver, so a wake that arrives after destruction is discarded). The
// callback's `user` pointer stays valid until `ferrous_autotune_free` returns,
// which happens before QObject teardown.
//
// A missing/incomplete DLL is not fatal: `available` stays false, `detail`
// lists the paths that were tried, and the dialog reports "Auto-tune bridge
// unavailable". The rest of the shell is unchanged.
class EngineBridge;

class AutotuneBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QVariantMap defaultConfig READ defaultConfig NOTIFY stateChanged)
    Q_PROPERTY(int pollHz READ pollHz CONSTANT)

    // ---- run state --------------------------------------------------------
    // 0..1, or -1 while the phase is indeterminate.
    Q_PROPERTY(qreal progress READ progress NOTIFY runChanged)
    Q_PROPERTY(bool running READ running NOTIFY runChanged)
    // PROBING, PREPARING, ENCODING, MEASURING, VERIFYING, DONE, FAILED,
    // CANCELLED, or STARTING before the first event.
    Q_PROPERTY(QString phase READ phase NOTIFY runChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY runChanged)
    // "ENCODING 3/8 - NVENC H.264 p5": the phase plus the candidate detail.
    Q_PROPERTY(QString phaseText READ phaseText NOTIFY runChanged)
    Q_PROPERTY(QString phaseLabel READ phaseLabel NOTIFY runChanged)
    Q_PROPERTY(int phaseDone READ phaseDone NOTIFY runChanged)
    Q_PROPERTY(int phaseTotal READ phaseTotal NOTIFY runChanged)
    Q_PROPERTY(QString errorText READ errorText NOTIFY runChanged)
    Q_PROPERTY(int elapsedMs READ elapsedMs NOTIFY runChanged)
    Q_PROPERTY(int droppedEvents READ droppedEvents NOTIFY runChanged)
    // A handle is alive (running, or a finished run not freed yet). Evidence
    // runs assert this is false after a terminal event and dialog close.
    Q_PROPERTY(bool handleLive READ handleLive NOTIFY runChanged)

    // ---- result -----------------------------------------------------------
    Q_PROPERTY(QVariantMap result READ result NOTIFY resultChanged)
    Q_PROPERTY(QVariantMap chosen READ chosen NOTIFY resultChanged)
    Q_PROPERTY(QVariantList rows READ rows NOTIFY resultChanged)
    Q_PROPERTY(QStringList warnings READ warnings NOTIFY resultChanged)
    Q_PROPERTY(bool hasResult READ hasResult NOTIFY resultChanged)
    Q_PROPERTY(qreal runtimeSecs READ runtimeSecs NOTIFY resultChanged)

    // ---- apply ------------------------------------------------------------
    // idle | applying | applied | failed | refused
    Q_PROPERTY(QString applyState READ applyState NOTIFY applyChanged)
    Q_PROPERTY(QString applyText READ applyText NOTIFY applyChanged)
    Q_PROPERTY(bool canApply READ canApply NOTIFY applyChanged)

    // ---- configuration ----------------------------------------------------
    // The dialog's advanced form. Values are validated by the library; a
    // value it rejects leaves the run state untouched.
    Q_PROPERTY(int configWidth READ configWidth WRITE setConfigWidth NOTIFY configChanged)
    Q_PROPERTY(int configHeight READ configHeight WRITE setConfigHeight NOTIFY configChanged)
    Q_PROPERTY(int configFps READ configFps WRITE setConfigFps NOTIFY configChanged)
    Q_PROPERTY(qreal configClipSecs READ configClipSecs WRITE setConfigClipSecs NOTIFY configChanged)
    Q_PROPERTY(qreal configHeadroom READ configHeadroom WRITE setConfigHeadroom NOTIFY configChanged)
    Q_PROPERTY(qreal configBudgetSecs READ configBudgetSecs WRITE setConfigBudgetSecs NOTIFY configChanged)
    Q_PROPERTY(QString configRateControl READ configRateControl WRITE setConfigRateControl NOTIFY configChanged)
    Q_PROPERTY(int configQuality READ configQuality WRITE setConfigQuality NOTIFY configChanged)
    Q_PROPERTY(QString configJson READ configJson NOTIFY configChanged)

public:
    explicit AutotuneBridge(EngineBridge *engine, QObject *parent = nullptr);
    ~AutotuneBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    bool abiOk() const { return m_abiOk; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }
    QVariantMap defaultConfig() const { return m_defaultConfig; }
    int pollHz() const { return 30; }

    qreal progress() const { return m_progress; }
    bool running() const { return m_running; }
    QString phase() const { return m_phase; }
    QString statusText() const { return m_statusText; }
    QString phaseText() const;
    QString phaseLabel() const { return m_phaseLabel; }
    int phaseDone() const { return m_phaseDone; }
    int phaseTotal() const { return m_phaseTotal; }
    QString errorText() const { return m_errorText; }
    int elapsedMs() const;
    int droppedEvents() const { return m_droppedEvents; }
    bool handleLive() const { return m_handle != nullptr; }

    QVariantMap result() const { return m_result; }
    QVariantMap chosen() const { return m_chosen; }
    QVariantList rows() const { return m_rows; }
    QStringList warnings() const { return m_warnings; }
    bool hasResult() const { return !m_result.isEmpty(); }
    qreal runtimeSecs() const { return m_runtimeSecs; }

    QString applyState() const { return m_applyState; }
    QString applyText() const { return m_applyText; }
    bool canApply() const;

    int configWidth() const { return m_configWidth; }
    int configHeight() const { return m_configHeight; }
    int configFps() const { return m_configFps; }
    qreal configClipSecs() const { return m_configClipSecs; }
    qreal configHeadroom() const { return m_configHeadroom; }
    qreal configBudgetSecs() const { return m_configBudgetSecs; }
    QString configRateControl() const { return m_configRateControl; }
    int configQuality() const { return m_configQuality; }
    QString configJson() const;

    void setConfigWidth(int value);
    void setConfigHeight(int value);
    void setConfigFps(int value);
    void setConfigClipSecs(qreal value);
    void setConfigHeadroom(qreal value);
    void setConfigBudgetSecs(qreal value);
    void setConfigRateControl(const QString &value);
    void setConfigQuality(int value);

    // Starts the sweep with the dialog's config. Returns false (with
    // `errorText`) when the DLL is unavailable, a run is already active, or the
    // library rejected the config. Nothing is queued on failure.
    Q_INVOKABLE bool start();
    // Same, with an explicit config document (evidence runs use
    // {"enabled": false}; the library then finishes at once without FFmpeg).
    Q_INVOKABLE bool startWithConfig(const QString &configJson);
    // Asks the run to stop; the CANCELLED event arrives on a later poll. A
    // cancel with no active run is a no-op that returns false.
    Q_INVOKABLE bool cancel();
    // Applies `chosen` to the engine through the async settings path. Refused
    // while a sweep runs, without a result, or while the engine is not running.
    Q_INVOKABLE bool applyRecommended();
    // One-line diagnostics for --verify logs.
    Q_INVOKABLE QString report() const;
    Q_INVOKABLE QString resultReport() const;
    // The exact sections Apply would merge into the engine settings (stream,
    // record, video), for --verify only. Contains no stream key: it is built
    // from chosen.settings, never from the engine document.
    Q_INVOKABLE QString applyPatchForVerify() const;
    // Clears the result/recommendation (the dialog's Discard).
    Q_INVOKABLE void discardResult();
    // The dialog was closed. A run in flight is cancelled so the sweep cannot
    // outlive the dialog; the fixed result stays readable.
    Q_INVOKABLE void dialogClosed();

    // ---- offline evidence helpers (only act with setVerifyMode(true)) -----
    void setVerifyMode(bool verify) { m_verifyMode = verify; }
    // Feeds the real event mapping code without a run (progress/phase row).
    Q_INVOKABLE QString injectPhaseForVerify(int kind, int done, int total,
                                             const QString &label);
    // For the "apply refused while the engine is not running" case.
    Q_INVOKABLE bool verifySetEngineReady(bool ready);
    // Feeds a `ferrous.autotune/1` document through the real result parser so
    // --verify can exercise the field/table mapping without a 30-95 s sweep.
    // Logged as a fixture; never used by a normal run.
    Q_INVOKABLE bool loadResultForVerify(const QString &json);

signals:
    void stateChanged();
    void runChanged();
    void resultChanged();
    void applyChanged();
    void configChanged();
    // Posted from the Rust notify callback; only wakes the poller.
    void wake();

private slots:
    void poll();

private:
    void loadLibrary();
    void handleEvent(const FerrousAutotuneEvent &event);
    void applyProgressEvent(quint32 kind, quint32 done, quint32 total, const QString &label);
    void finish(qint64 elapsed);
    void releaseHandle();
    void resetResult();
    void applyResultJson(const QByteArray &json);
    void buildRows();
    void setError(const QString &text);
    void setApplyState(const QString &state, const QString &text);
    void onEngineEvent(const QString &kind, const QString &message, bool error);
    bool engineReady() const;
    QJsonObject recommendationPatch() const;
    QString takeError() const;
    QString phaseForKind(quint32 kind) const;
    QString statusForEvent(const FerrousAutotuneEvent &event) const;
    static void notifyThunk(void *user);

    EngineBridge *m_engine = nullptr;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    bool m_abiOk = false;
    QVariantMap m_defaultConfig;

    // Resolved entry points.
    quint32 (*m_abiVersionFn)() = nullptr;
    const char *(*m_versionStringFn)() = nullptr;
    void (*m_stringFreeFn)(char *) = nullptr;
    char *(*m_lastErrorFn)() = nullptr;
    qint32 (*m_defaultConfigFn)(char **) = nullptr;
    FerrousAutotune *(*m_startFn)(const char *, FerrousAutotuneNotifyFn, void *) = nullptr;
    qint32 (*m_cancelFn)(FerrousAutotune *) = nullptr;
    void (*m_freeFn)(FerrousAutotune *) = nullptr;
    qint32 (*m_stateFn)(FerrousAutotune *) = nullptr;
    qint32 (*m_pollFn)(FerrousAutotune *, FerrousAutotuneEvent *, quint32) = nullptr;
    qint32 (*m_resultFn)(FerrousAutotune *, char **) = nullptr;

    FerrousAutotune *m_handle = nullptr;
    QTimer m_pollTimer;
    QElapsedTimer m_clock;
    qint64 m_elapsedMs = 0;
    qint64 m_lastEmittedElapsed = -1;

    bool m_running = false;
    bool m_verifyMode = false;
    bool m_verifyEngineReady = false;
    bool m_verifyEngineReadyValid = false;
    qreal m_progress = -1.0;
    QString m_phase = QStringLiteral("IDLE");
    QString m_statusText = QStringLiteral("Not measured yet");
    QString m_errorText;
    int m_droppedEvents = 0;
    int m_phaseKind = 0;
    int m_phaseDone = 0;
    int m_phaseTotal = 0;
    QString m_phaseLabel;

    QVariantMap m_result;
    QVariantMap m_chosen;
    QVariantList m_rows;
    QStringList m_warnings;
    qreal m_runtimeSecs = 0.0;

    QString m_applyState = QStringLiteral("idle");
    QString m_applyText;
    bool m_applyPending = false;

    int m_configWidth = 1920;
    int m_configHeight = 1080;
    int m_configFps = 60;
    qreal m_configClipSecs = 2.0;
    qreal m_configHeadroom = 1.2;
    qreal m_configBudgetSecs = 75.0;
    QString m_configRateControl = QStringLiteral("quality");
    int m_configQuality = 20;
};
