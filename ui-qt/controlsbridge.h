#pragma once

#include <QJsonObject>
#include <QElapsedTimer>
#include <QObject>
#include <QString>
#include <QTimer>
#include <QVariant>
#include <QVariantMap>

class EngineBridge;
class PreflightBridge;

// One output slot (record / stream / replay / vcam) as the Controls panel sees
// it. The ABI reports "FERROUS_OK" for an *accepted* request, not a running
// output, so the bridge keeps a local pending flag until an FFI output event or
// the snapshot confirms the transition.
//
// QML binds to `controlsBridge.record.state` etc. Each slot emits its own
// `changed()` only when one of its fields actually changed, so a frame counter
// on the record card never re-evaluates the stream/replay/vcam cards.
class OutputState final : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString id READ id CONSTANT)
    Q_PROPERTY(QString title READ title CONSTANT)
    // idle | starting | running | stopping | failed  (idle == "stopped").
    Q_PROPERTY(QString state READ state NOTIFY changed)
    Q_PROPERTY(QString stateLabel READ stateLabel NOTIFY changed)
    // An accepted request is still in flight (start or stop).
    Q_PROPERTY(bool pending READ pending NOTIFY changed)
    Q_PROPERTY(bool active READ active NOTIFY changed)
    Q_PROPERTY(QString path READ path NOTIFY changed)
    Q_PROPERTY(QString target READ target NOTIFY changed)
    Q_PROPERTY(double elapsedSecs READ elapsedSecs NOTIFY changed)
    Q_PROPERTY(QString elapsedText READ elapsedText NOTIFY changed)
    Q_PROPERTY(qulonglong frames READ frames NOTIFY changed)
    Q_PROPERTY(qulonglong framesSkipped READ framesSkipped NOTIFY changed)
    Q_PROPERTY(double bitrateKbps READ bitrateKbps NOTIFY changed)
    Q_PROPERTY(double speed READ speed NOTIFY changed)
    Q_PROPERTY(qlonglong bytes READ bytes NOTIFY changed)
    // The engine's output lifecycle: starting/running/stopping/stopped/failed/cancelled. `state`
    // stays the FFI slot vocabulary for compatibility; `phase` adds `cancelled` and keeps a
    // stopped-with-error visible as failed instead of a bare stopped.
    Q_PROPERTY(QString phase READ phase NOTIFY changed)
    // Bytes the muxer produced (FFmpeg size=), monotonic; 0 until its first progress line.
    // `bytes` is the historical piped/input counter (or the final file size after a stop).
    Q_PROPERTY(qlonglong bytesOutput READ bytesOutput NOTIFY changed)
    // A/V drift of the last stop in ms; invalid (undefined in QML) until both audio and video
    // reached the muxer, so a video-only output does not report its duration as drift.
    Q_PROPERTY(QVariant driftMs READ driftMs NOTIFY changed)
    // The terminal stop report: {status, bytes, frames, elapsed_secs, drift_ms, error}. Empty until
    // the output stops; a second stop does not change it (see `stopSeq`).
    Q_PROPERTY(QVariantMap lastStop READ lastStop NOTIFY changed)
    Q_PROPERTY(bool hasLastStop READ hasLastStop NOTIFY changed)
    // Display-ready one-liner for the stop completion toast (size + drift, or the error and
    // "not retried" when it looks permanent, such as a full disk).
    Q_PROPERTY(QString lastStopText READ lastStopText NOTIFY changed)
    // Replay only: the ring's facts while it runs; zero when there is no ring.
    Q_PROPERTY(int replaySegments READ replaySegments NOTIFY changed)
    Q_PROPERTY(int replaySegmentsRetained READ replaySegmentsRetained NOTIFY changed)
    Q_PROPERTY(int replaySegmentSecs READ replaySegmentSecs NOTIFY changed)
    Q_PROPERTY(qlonglong replayBytes READ replayBytes NOTIFY changed)
    Q_PROPERTY(int replaySeconds READ replaySeconds NOTIFY changed)
    Q_PROPERTY(bool reconnecting READ reconnecting NOTIFY changed)
    Q_PROPERTY(bool connected READ connected NOTIFY changed)
    Q_PROPERTY(QString error READ error NOTIFY changed)
    // Compact metrics line for the card: elapsed · frames · kbps · speed.
    Q_PROPERTY(QString summary READ summary NOTIFY changed)
    // Replay only: the path returned by the last save.
    Q_PROPERTY(QString lastSavePath READ lastSavePath NOTIFY changed)
    Q_PROPERTY(QString lastSaveText READ lastSaveText NOTIFY changed)

public:
    OutputState(QString id, QString title, QObject *parent = nullptr);

    QString id() const { return m_id; }
    QString title() const { return m_title; }
    QString state() const { return m_state; }
    QString stateLabel() const;
    bool pending() const { return m_pending; }
    bool active() const { return m_active; }
    QString path() const { return m_path; }
    QString target() const { return m_target; }
    double elapsedSecs() const { return m_elapsedSecs; }
    QString elapsedText() const;
    qulonglong frames() const { return m_frames; }
    qulonglong framesSkipped() const { return m_framesSkipped; }
    double bitrateKbps() const { return m_bitrateKbps; }
    double speed() const { return m_speed; }
    qlonglong bytes() const { return m_bytes; }
    QString phase() const { return m_phase; }
    qlonglong bytesOutput() const { return m_bytesOutput; }
    QVariant driftMs() const { return m_driftMs; }
    QVariantMap lastStop() const { return m_lastStop; }
    bool hasLastStop() const { return !m_lastStop.isEmpty(); }
    QString lastStopText() const { return m_lastStopText; }
    int replaySegments() const { return m_replaySegments; }
    int replaySegmentsRetained() const { return m_replaySegmentsRetained; }
    int replaySegmentSecs() const { return m_replaySegmentSecs; }
    qlonglong replayBytes() const { return m_replayBytes; }
    int replaySeconds() const { return m_replaySeconds; }
    bool reconnecting() const { return m_reconnecting; }
    bool connected() const { return m_connected; }
    QString error() const { return m_error; }
    QString summary() const;
    QString lastSavePath() const { return m_lastSavePath; }
    QString lastSaveText() const;

    // Snapshot / event entry points. Both return true when something visible
    // changed, so the caller can decide whether to emit.
    bool updateFromJson(const QJsonObject &object);
    bool applyEvent(int kind, const QJsonObject &payload);

    // Accepted request bookkeeping. `state` is the ABI vocabulary; the panel
    // shows it as the pending chip until an event confirms it.
    void beginPending(const QString &state);
    void clearPending();
    void setState(const QString &state, const QString &error = QString());
    void setSavePath(const QString &path);
    void reset();

signals:
    void changed();
    // A stop reached its terminal report. `summary` is display-ready (the slot title, final size,
    // drift or error) and `ok` is false for a stopped-with-error; the shell raises one toast per
    // stop (a second stop on a stopped slot emits nothing).
    void stopCompleted(const QString &summary, bool ok);

private:
    void emitChanged();
    void updateLastStop(const QJsonObject &stop);
    void updateReplay(const QJsonObject &replay);

    QString m_id;
    QString m_title;
    QString m_state = QStringLiteral("stopped");
    bool m_pending = false;
    bool m_active = false;
    QString m_path;
    QString m_target;
    double m_elapsedSecs = 0.0;
    qulonglong m_frames = 0;
    qulonglong m_framesSkipped = 0;
    double m_bitrateKbps = 0.0;
    double m_speed = 0.0;
    qlonglong m_bytes = -1;
    QString m_phase = QStringLiteral("stopped");
    qlonglong m_bytesOutput = -1;
    QVariant m_driftMs;
    QVariantMap m_lastStop;
    QString m_lastStopText;
    quint64 m_stopSeq = 0;
    bool m_stopSeqSeen = false;
    int m_replaySegments = 0;
    int m_replaySegmentsRetained = 0;
    int m_replaySegmentSecs = 0;
    qlonglong m_replayBytes = 0;
    int m_replaySeconds = 0;
    bool m_reconnecting = false;
    bool m_connected = false;
    QString m_error;
    QString m_lastSavePath;
    // "running" for a start, "stopped" for a stop; used to resolve the pending
    // chip against the snapshot until an event arrives.
    QString m_pendingTarget;
    QElapsedTimer m_pendingSince;
};

// Controls dock bridge: record / stream / replay / virtual camera on the FFI
// that landed with the output slice.
//
// Polling policy:
//   * `ferrous_outputs_get_json` is polled at 4 Hz (250 ms). It is a `try_lock`
//     call, so it never waits for a settings apply. The counters do not need
//     60 Hz: the panel shows elapsed/frames/kbitrate, and transitions come from
//     the 50 Hz engine event pump (`EngineBridge::outputEvent`).
//   * A start/stop click marks the slot pending immediately. FERROUS_OK means
//     "queued", and a stop issued during a start is queued too, so the panel
//     must never claim "running" before the event/snapshot says so.
//   * Stream keys are never logged, stored, or echoed. `startStream()` takes a
//     session document for presets (`{}` = saved settings); the panel's custom
//     path uses `startStreamWithCredentials()`, which builds the document in
//     C++ from a masked field and wipes it after the call.
class ControlsBridge final : public QObject
{
    Q_OBJECT
    Q_PROPERTY(bool available READ available NOTIFY statusChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)
    Q_PROPERTY(QString engineState READ engineState NOTIFY statusChanged)
    Q_PROPERTY(int pendingCount READ pendingCount NOTIFY statusChanged)
    Q_PROPERTY(int pollHz READ pollHz CONSTANT)
    // The worst case a queued stop takes (the engine's STOP_BOUND, from the status JSON; 17 s in a
    // release build). The "stopping…" tooltip and the shell's own timeout read this rather than
    // hardcoding it.
    Q_PROPERTY(double stopBoundSecs READ stopBoundSecs NOTIFY statusChanged)
    Q_PROPERTY(QString snapshotText READ snapshotText NOTIFY statusChanged)
    Q_PROPERTY(QObject *record READ record CONSTANT)
    // RecordSettings::vertical_too's companion file: no start/stop of its own (it starts and stops
    // with `record`), so it has a state/active/path/bytes/frames reading but never goes "pending"
    // and is never a `slotForSubject` target (see ferrous_outputs_get_json's record_vertical doc
    // comment, ferrous-ffi/src/outputs.rs).
    Q_PROPERTY(QObject *recordVertical READ recordVertical CONSTANT)
    Q_PROPERTY(QObject *stream READ stream CONSTANT)
    Q_PROPERTY(QObject *replay READ replay CONSTANT)
    Q_PROPERTY(QObject *vcam READ vcam CONSTANT)

    // ---- media gate -------------------------------------------------------
    // Mirrors PreflightBridge's cached `ffmpeg` + `encoders` verdict. Start is
    // refused while `mediaChecked && !mediaReady`; `mediaProblem` is the exact
    // actionable text the banner shows and the start error repeats. A WARN
    // never blocks (a build without NVENC still records on libx264), and an
    // unavailable checker leaves `mediaChecked` false so recording is not
    // blocked by an optional DLL.
    Q_PROPERTY(bool mediaChecking READ mediaChecking NOTIFY mediaChanged)
    Q_PROPERTY(bool mediaChecked READ mediaChecked NOTIFY mediaChanged)
    Q_PROPERTY(bool mediaReady READ mediaReady NOTIFY mediaChanged)
    Q_PROPERTY(QString mediaProblem READ mediaProblem NOTIFY mediaChanged)
    Q_PROPERTY(QString mediaDetail READ mediaDetail NOTIFY mediaChanged)
    Q_PROPERTY(QString mediaFfmpegPath READ mediaFfmpegPath NOTIFY mediaChanged)
    Q_PROPERTY(int mediaCheckId READ mediaCheckId NOTIFY mediaChanged)
    Q_PROPERTY(int mediaRuns READ mediaRuns NOTIFY mediaChanged)
    // The strip is dismissible for one check result; the next completed check
    // gives it a new id and it comes back if the problem is still there.
    Q_PROPERTY(bool mediaBannerVisible READ mediaBannerVisible NOTIFY mediaChanged)

public:
    explicit ControlsBridge(EngineBridge *engine, QObject *parent = nullptr);

    // Attached from main.cpp after PreflightBridge exists. The startup check is
    // requested here (or on the engine-ready transition) and after a settings
    // apply that changed the FFmpeg path.
    void setPreflight(PreflightBridge *preflight);

    bool mediaChecking() const;
    bool mediaChecked() const;
    // True until a completed check says otherwise, so the gate never blocks
    // recording when no verdict exists.
    bool mediaReady() const;
    QString mediaProblem() const;
    QString mediaDetail() const;
    QString mediaFfmpegPath() const;
    int mediaCheckId() const;
    int mediaRuns() const;
    bool mediaBannerVisible() const;

    Q_INVOKABLE void dismissMediaBanner();
    Q_INVOKABLE bool recheckMedia();
    Q_INVOKABLE QString mediaReport() const;

    bool available() const;
    QString statusText() const { return m_statusText; }
    QString detail() const;
    QString lastError() const { return m_lastError; }
    QString engineState() const { return m_engineState; }
    int pendingCount() const;
    int pollHz() const { return 4; }
    double stopBoundSecs() const { return m_stopBoundSecs; }
    QString snapshotText() const { return m_snapshotText; }

    OutputState *record() const { return m_record; }
    OutputState *recordVertical() const { return m_recordVertical; }
    OutputState *stream() const { return m_stream; }
    OutputState *replay() const { return m_replay; }
    OutputState *vcam() const { return m_vcam; }

    Q_INVOKABLE bool startRecord();
    Q_INVOKABLE bool stopRecord();
    Q_INVOKABLE bool startStream(const QString &sessionJson);
    Q_INVOKABLE bool startStreamWithCredentials(const QString &server, const QString &key);
    Q_INVOKABLE bool stopStream();
    Q_INVOKABLE bool startReplay();
    Q_INVOKABLE bool stopReplay();
    Q_INVOKABLE bool saveReplay();
    Q_INVOKABLE bool startVcam();
    Q_INVOKABLE bool stopVcam();
    Q_INVOKABLE void refreshOutputs();

signals:
    void statusChanged();
    // Fired whenever any slot changed (used by the toolbar record chip).
    void outputsChanged();
    // One terminal stop, for the completion toast: `id` is the slot id (record/stream/replay/
    // vcam), `summary` is display-ready and `ok` is false for a stopped-with-error. Emitted once
    // per stop (the slot's stop_seq must advance), so a second stop cannot duplicate it.
    void outputStopped(const QString &id, const QString &summary, bool ok);
    // The cached media verdict or its banner state changed.
    void mediaChanged();
    // A start was refused before it reached the engine. `operation` is
    // "record" / "stream" / "replay"; `message` is `mediaProblem`.
    void startRefused(const QString &operation, const QString &message);

private:
    void onOutputEvent(int kind, int subjectId, const QString &payloadJson);
    void onEngineStatusChanged();
    void onEngineEvent(const QString &kind, const QString &message, bool error);
    void scheduleRefresh(int delayMs = 120);
    void setLastError(const QString &error);
    void setEngineState(const QString &state);
    void updateStatus();
    void requestStartupMediaCheck();
    void recheckMediaAfterSettings();
    // Returns true (with the exact problem) when the cached check says an
    // output cannot start. Never consults the engine.
    bool mediaBlocked(QString *problem) const;
    bool refuseStart(const QString &operation);
    OutputState *slotForSubject(int subjectId) const;
    static bool isQueued(qint32 code) { return code == 0; }

    EngineBridge *m_engine = nullptr;
    PreflightBridge *m_preflight = nullptr;
    OutputState *m_record = nullptr;
    OutputState *m_recordVertical = nullptr;
    OutputState *m_stream = nullptr;
    OutputState *m_replay = nullptr;
    OutputState *m_vcam = nullptr;
    QTimer m_pollTimer;
    QTimer m_refreshTimer;
    QString m_statusText;
    QString m_detail;
    QString m_lastError;
    QString m_engineState;
    QString m_snapshotText;
    double m_stopBoundSecs = 17.0;
    quint64 m_engineEpoch = 0;
    bool m_mediaStartupRequested = false;
    int m_dismissedMediaCheckId = -1;
};
