#include "controlsbridge.h"

#include "enginebridge.h"

#include <QDebug>
#include <QDir>
#include <QJsonDocument>
#include <QJsonParseError>
#include <QJsonValue>
#include <QLocale>

namespace {

// Bell-style elapsed text: H:MM:SS once past an hour, MM:SS before that.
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

QString compactNumber(qulonglong value)
{
    return QLocale::system().toString(static_cast<qlonglong>(value));
}

QJsonObject parseObject(const QString &json)
{
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    return document.isObject() ? document.object() : QJsonObject();
}

} // namespace

// ---------------------------------------------------------------------------
// OutputState
// ---------------------------------------------------------------------------

OutputState::OutputState(QString id, QString title, QObject *parent)
    : QObject(parent), m_id(std::move(id)), m_title(std::move(title))
{
}

void OutputState::emitChanged()
{
    emit changed();
}

QString OutputState::stateLabel() const
{
    if (m_pending) {
        if (m_pendingTarget == QLatin1String("stopped"))
            return QStringLiteral("STOPPING");
        return QStringLiteral("STARTING");
    }
    if (m_state == QLatin1String("running"))
        return QStringLiteral("RUNNING");
    if (m_state == QLatin1String("starting"))
        return QStringLiteral("STARTING");
    if (m_state == QLatin1String("stopping"))
        return QStringLiteral("STOPPING");
    if (m_state == QLatin1String("failed"))
        return QStringLiteral("FAILED");
    return QStringLiteral("IDLE");
}

QString OutputState::elapsedText() const
{
    return formatElapsed(m_elapsedSecs);
}

QString OutputState::summary() const
{
    QStringList parts;
    if (m_state == QLatin1String("running") || m_elapsedSecs > 0.0)
        parts << elapsedText();
    if (m_frames > 0)
        parts << compactNumber(m_frames) + QStringLiteral(" frames");
    if (m_bitrateKbps > 0.0)
        parts << QStringLiteral("%1 kbps").arg(m_bitrateKbps, 0, 'f', 0);
    if (m_speed > 0.0 && m_state == QLatin1String("running"))
        parts << QStringLiteral("%1×").arg(m_speed, 0, 'f', 2);
    if (m_reconnecting)
        parts << QStringLiteral("reconnecting");
    if (!m_error.isEmpty())
        parts << m_error;
    if (parts.isEmpty())
        return QStringLiteral("idle");
    return parts.join(QStringLiteral(" · "));
}

QString OutputState::lastSaveText() const
{
    if (m_lastSavePath.isEmpty())
        return QString();
    return QStringLiteral("saved %1").arg(QDir::toNativeSeparators(m_lastSavePath));
}

bool OutputState::updateFromJson(const QJsonObject &object)
{
    if (object.isEmpty())
        return false;

    const QString beforeState = m_state;
    const bool beforePending = m_pending;
    const bool beforeActive = m_active;
    const QString beforePath = m_path;
    const QString beforeTarget = m_target;
    const double beforeElapsed = m_elapsedSecs;
    const qulonglong beforeFrames = m_frames;
    const qulonglong beforeSkipped = m_framesSkipped;
    const double beforeBitrate = m_bitrateKbps;
    const double beforeSpeed = m_speed;
    const qlonglong beforeBytes = m_bytes;
    const bool beforeReconnecting = m_reconnecting;
    const bool beforeConnected = m_connected;
    const QString beforeError = m_error;

    const QString reported = object.value(QStringLiteral("state")).toString();
    if (m_pending) {
        if (!m_pendingSince.isValid())
            m_pendingSince.start();
        const bool expired = m_pendingSince.elapsed() > 6000;
        if (reported == QLatin1String("failed")) {
            m_state = reported;
            m_pending = false;
        } else if (m_pendingTarget == QLatin1String("running")) {
            if (reported == QLatin1String("running") || reported == QLatin1String("starting")) {
                m_state = reported;
                if (reported == QLatin1String("running"))
                    m_pending = false;
            } else if (expired) {
                // No event and no transition: trust the snapshot again rather
                // than leaving the chip spinning forever.
                m_pending = false;
                m_state = reported.isEmpty() ? QStringLiteral("stopped") : reported;
            }
        } else { // pending stop
            if (reported == QLatin1String("stopped")) {
                m_state = reported;
                m_pending = false;
            } else if (reported == QLatin1String("stopping")
                       || reported == QLatin1String("running")
                       || reported == QLatin1String("starting")) {
                m_state = QStringLiteral("stopping");
            } else if (expired) {
                m_pending = false;
                m_state = reported.isEmpty() ? QStringLiteral("stopped") : reported;
            }
        }
    } else if (!reported.isEmpty()) {
        m_state = reported;
    }

    m_active = object.value(QStringLiteral("active")).toBool(m_active);
    const QString path = object.value(QStringLiteral("path")).toString();
    if (!path.isEmpty())
        m_path = path;
    const QString target = object.value(QStringLiteral("target")).toString();
    if (!target.isEmpty())
        m_target = target;
    m_elapsedSecs = object.value(QStringLiteral("elapsed_secs")).toDouble(m_elapsedSecs);
    m_frames = static_cast<qulonglong>(
        object.value(QStringLiteral("frames")).toDouble(static_cast<double>(m_frames)));
    m_framesSkipped = static_cast<qulonglong>(
        object.value(QStringLiteral("frames_skipped")).toDouble(static_cast<double>(m_framesSkipped)));
    if (object.contains(QStringLiteral("bitrate_kbps"))
        && !object.value(QStringLiteral("bitrate_kbps")).isNull()) {
        m_bitrateKbps = object.value(QStringLiteral("bitrate_kbps")).toDouble(m_bitrateKbps);
    }
    m_speed = object.value(QStringLiteral("speed")).toDouble(m_speed);
    const QJsonValue bytesValue = object.value(QStringLiteral("bytes"));
    m_bytes = bytesValue.isNull() ? -1
                                   : static_cast<qlonglong>(bytesValue.toDouble(0.0));
    m_reconnecting = object.value(QStringLiteral("reconnecting")).toBool(m_reconnecting);
    m_connected = object.value(QStringLiteral("connected")).toBool(m_connected);
    const QJsonValue errorValue = object.value(QStringLiteral("error"));
    m_error = errorValue.isNull() ? QString() : errorValue.toString();

    const bool changed = m_state != beforeState || m_pending != beforePending
                         || m_active != beforeActive || m_path != beforePath
                         || m_target != beforeTarget || m_elapsedSecs != beforeElapsed
                         || m_frames != beforeFrames || m_framesSkipped != beforeSkipped
                         || m_bitrateKbps != beforeBitrate || m_speed != beforeSpeed
                         || m_bytes != beforeBytes || m_reconnecting != beforeReconnecting
                         || m_connected != beforeConnected || m_error != beforeError;
    if (changed)
        emitChanged();
    return changed;
}

bool OutputState::applyEvent(int kind, const QJsonObject &payload)
{
    const QString beforeState = m_state;
    const bool beforePending = m_pending;
    const bool beforeActive = m_active;
    const QString beforePath = m_path;
    const QString beforeError = m_error;
    const double beforeElapsed = m_elapsedSecs;

    if (kind == FERROUS_EV_OUTPUT_STARTED) {
        m_state = QStringLiteral("running");
        m_active = true;
        m_pending = false;
        const QString path = payload.value(QStringLiteral("path")).toString();
        if (!path.isEmpty())
            m_path = path;
        const QString target = payload.value(QStringLiteral("target")).toString();
        if (!target.isEmpty())
            m_target = target;
        const QJsonValue warning = payload.value(QStringLiteral("warning"));
        m_error = warning.isNull() ? QString() : warning.toString();
    } else if (kind == FERROUS_EV_OUTPUT_STOPPED) {
        m_state = QStringLiteral("stopped");
        m_active = false;
        m_pending = false;
        const QString path = payload.value(QStringLiteral("path")).toString();
        if (!path.isEmpty())
            m_path = path;
        if (payload.contains(QStringLiteral("elapsed_secs")))
            m_elapsedSecs = payload.value(QStringLiteral("elapsed_secs")).toDouble(m_elapsedSecs);
    } else if (kind == FERROUS_EV_OUTPUT_FAILED) {
        m_state = QStringLiteral("failed");
        m_active = false;
        m_pending = false;
        const QString message = payload.value(QStringLiteral("message")).toString();
        if (!message.isEmpty())
            m_error = message;
    } else {
        return false;
    }

    const bool changed = m_state != beforeState || m_pending != beforePending
                         || m_active != beforeActive || m_path != beforePath
                         || m_error != beforeError || m_elapsedSecs != beforeElapsed;
    if (changed)
        emitChanged();
    return changed;
}

void OutputState::beginPending(const QString &state)
{
    m_state = state;
    m_pending = true;
    m_pendingTarget = state == QLatin1String("stopping") ? QStringLiteral("stopped")
                                                         : QStringLiteral("running");
    m_pendingSince.start();
    m_error.clear();
    emitChanged();
}

void OutputState::clearPending()
{
    m_pending = false;
    m_pendingSince.invalidate();
    emitChanged();
}

void OutputState::setState(const QString &state, const QString &error)
{
    const bool changed = m_state != state || m_error != error;
    m_state = state;
    m_error = error;
    if (changed)
        emitChanged();
}

void OutputState::setSavePath(const QString &path)
{
    if (m_lastSavePath == path)
        return;
    m_lastSavePath = path;
    emitChanged();
}

void OutputState::reset()
{
    m_state = QStringLiteral("stopped");
    m_pending = false;
    m_pendingTarget.clear();
    m_pendingSince.invalidate();
    m_active = false;
    m_path.clear();
    m_target.clear();
    m_elapsedSecs = 0.0;
    m_frames = 0;
    m_framesSkipped = 0;
    m_bitrateKbps = 0.0;
    m_speed = 0.0;
    m_bytes = -1;
    m_reconnecting = false;
    m_connected = false;
    m_error.clear();
    emitChanged();
}

// ---------------------------------------------------------------------------
// ControlsBridge
// ---------------------------------------------------------------------------

ControlsBridge::ControlsBridge(EngineBridge *engine, QObject *parent)
    : QObject(parent), m_engine(engine)
{
    m_record = new OutputState(QStringLiteral("record"), QStringLiteral("RECORD"), this);
    m_stream = new OutputState(QStringLiteral("stream"), QStringLiteral("STREAM"), this);
    m_replay = new OutputState(QStringLiteral("replay"), QStringLiteral("REPLAY"), this);
    m_vcam = new OutputState(QStringLiteral("vcam"), QStringLiteral("VIRTUAL CAMERA"), this);

    m_pollTimer.setInterval(250); // 4 Hz: see the class comment.
    connect(&m_pollTimer, &QTimer::timeout, this, &ControlsBridge::refreshOutputs);

    m_refreshTimer.setSingleShot(true);
    m_refreshTimer.setInterval(120);
    connect(&m_refreshTimer, &QTimer::timeout, this, &ControlsBridge::refreshOutputs);

    if (m_engine != nullptr) {
        m_engineEpoch = m_engine->engineEpoch();
        connect(m_engine, &EngineBridge::outputEvent, this, &ControlsBridge::onOutputEvent);
        connect(m_engine, &EngineBridge::statusChanged, this,
                &ControlsBridge::onEngineStatusChanged);
    }

    for (OutputState *slot : {m_record, m_stream, m_replay, m_vcam}) {
        connect(slot, &OutputState::changed, this, &ControlsBridge::outputsChanged);
    }

    onEngineStatusChanged();
}

bool ControlsBridge::available() const
{
    return m_engine != nullptr && m_engine->outputFfiAvailable();
}

QString ControlsBridge::detail() const
{
    if (m_engine == nullptr)
        return QStringLiteral("no engine bridge");
    if (!m_engine->outputFfiAvailable()) {
        return QStringLiteral("ferrous_ffi.dll does not export the output ABI "
                              "(ferrous_record_start/…/ferrous_outputs_get_json). "
                              "Build it with: cargo build --release -p ferrous-ffi");
    }
    return QStringLiteral("ferrous_outputs_get_json polled at %1 Hz on the GUI thread; "
                          "output events arrive through the engine event pump.")
        .arg(pollHz());
}

int ControlsBridge::pendingCount() const
{
    int count = 0;
    for (OutputState *slot : {m_record, m_stream, m_replay, m_vcam}) {
        if (slot->pending())
            ++count;
    }
    return count;
}

void ControlsBridge::onEngineStatusChanged()
{
    if (m_engine == nullptr)
        return;

    const quint64 epoch = m_engine->engineEpoch();
    if (epoch != m_engineEpoch) {
        // A re-scan created a new engine: the old output slots are gone with
        // the handle, so show them idle instead of stale running chips.
        m_engineEpoch = epoch;
        m_record->reset();
        m_stream->reset();
        m_replay->reset();
        m_vcam->reset();
        m_engineState.clear();
        m_snapshotText.clear();
    }

    const bool ready = m_engine->ready();
    if (ready && available()) {
        if (!m_pollTimer.isActive())
            m_pollTimer.start();
    } else {
        m_pollTimer.stop();
    }
    updateStatus();
    emit statusChanged();
}

void ControlsBridge::updateStatus()
{
    QString status;
    if (!available())
        status = QStringLiteral("outputs: FFI unavailable");
    else if (m_engineState.isEmpty())
        status = QStringLiteral("outputs: waiting for the engine");
    else
        status = QStringLiteral("outputs: %1 · %2 Hz snapshot").arg(m_engineState).arg(pollHz());

    if (status == m_statusText)
        return;
    m_statusText = status;
    emit statusChanged();
}

void ControlsBridge::refreshOutputs()
{
    if (m_engine == nullptr || !available() || !m_engine->ready()) {
        m_pollTimer.stop();
        return;
    }

    QString json;
    const qint32 code = m_engine->outputsJson(&json);
    if (code != FERROUS_OK) {
        // BUSY/AGAIN/NOT_RUNNING are informational while the worker owns the
        // engine; only a real error is surfaced in the panel.
        if (code != FERROUS_E_BUSY && code != FERROUS_E_AGAIN && code != FERROUS_E_NOT_RUNNING)
            setLastError(QStringLiteral("outputs_get_json: %1 - %2")
                             .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return;
    }

    const QJsonObject object = parseObject(json);
    if (object.isEmpty()) {
        setLastError(QStringLiteral("outputs_get_json returned malformed JSON"));
        return;
    }

    const QString engineState = object.value(QStringLiteral("engine_state")).toString();
    if (engineState != m_engineState) {
        m_engineState = engineState;
        emit statusChanged();
    }

    m_record->updateFromJson(object.value(QStringLiteral("record")).toObject());
    m_stream->updateFromJson(object.value(QStringLiteral("stream")).toObject());
    m_replay->updateFromJson(object.value(QStringLiteral("replay")).toObject());
    m_vcam->updateFromJson(object.value(QStringLiteral("vcam")).toObject());

    m_snapshotText = QStringLiteral("record=%1 stream=%2 replay=%3 vcam=%4")
                         .arg(m_record->state(), m_stream->state(), m_replay->state(),
                              m_vcam->state());
    updateStatus();
}

void ControlsBridge::setLastError(const QString &error)
{
    if (m_lastError == error) {
        emit statusChanged();
        return;
    }
    m_lastError = error;
    qWarning().noquote() << "[controls]" << error;
    emit statusChanged();
}

void ControlsBridge::setEngineState(const QString &state)
{
    if (m_engineState == state)
        return;
    m_engineState = state;
    emit statusChanged();
}

void ControlsBridge::scheduleRefresh(int delayMs)
{
    m_refreshTimer.start(delayMs);
}

void ControlsBridge::onOutputEvent(int kind, int subjectId, const QString &payloadJson)
{
    OutputState *slot = slotForSubject(subjectId);
    if (slot == nullptr)
        return;
    const QJsonObject payload = parseObject(payloadJson);
    slot->applyEvent(kind, payload);
    emit outputsChanged();
    // Counters/paths behind the event arrive with the next snapshot.
    scheduleRefresh(60);
    updateStatus();
}

OutputState *ControlsBridge::slotForSubject(int subjectId) const
{
    switch (subjectId) {
    case FERROUS_OUTPUT_RECORD: return m_record;
    case FERROUS_OUTPUT_STREAM: return m_stream;
    case FERROUS_OUTPUT_REPLAY: return m_replay;
    case FERROUS_OUTPUT_VCAM: return m_vcam;
    default: return nullptr;
    }
}

bool ControlsBridge::startRecord()
{
    if (!available()) {
        setLastError(QStringLiteral("record_start: output FFI unavailable"));
        return false;
    }
    if (m_record->state() == QLatin1String("running")
        || m_record->state() == QLatin1String("starting")) {
        setLastError(QStringLiteral("record_start: already starting/running"));
        return false;
    }
    QString path;
    const qint32 code = m_engine->recordStart(&path);
    if (!isQueued(code)) {
        setLastError(QStringLiteral("record_start: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return false;
    }
    m_record->beginPending(QStringLiteral("starting"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::stopRecord()
{
    if (!available())
        return false;
    const QString state = m_record->state();
    if (state == QLatin1String("stopped") || state == QLatin1String("failed"))
        return false;
    m_engine->recordStop();
    m_record->beginPending(QStringLiteral("stopping"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::startStream(const QString &sessionJson)
{
    if (!available()) {
        setLastError(QStringLiteral("stream_start: output FFI unavailable"));
        return false;
    }
    // Validate before touching the state machine: malformed JSON must be
    // rejected locally, exactly like the ABI does, without a pending chip.
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(sessionJson.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        setLastError(QStringLiteral("stream_start: invalid session JSON: %1")
                         .arg(parseError.errorString()));
        return false;
    }
    if (!document.isObject()) {
        setLastError(QStringLiteral("stream_start: session JSON must be an object"));
        return false;
    }
    if (m_stream->state() == QLatin1String("running")
        || m_stream->state() == QLatin1String("starting")) {
        setLastError(QStringLiteral("stream_start: already starting/running"));
        return false;
    }

    const qint32 code = m_engine->streamStartJson(sessionJson);
    if (!isQueued(code)) {
        setLastError(QStringLiteral("stream_start: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return false;
    }
    m_stream->beginPending(QStringLiteral("starting"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::startStreamWithCredentials(const QString &server, const QString &key)
{
    if (!available()) {
        setLastError(QStringLiteral("stream_start: output FFI unavailable"));
        return false;
    }
    if (server.trimmed().isEmpty() || key.isEmpty()) {
        setLastError(QStringLiteral("stream_start: server URL and stream key are required"));
        return false;
    }
    if (m_stream->state() == QLatin1String("running")
        || m_stream->state() == QLatin1String("starting")) {
        setLastError(QStringLiteral("stream_start: already starting/running"));
        return false;
    }

    QString error;
    QByteArray keyBytes = key.toUtf8();
    const bool started = m_engine->startStreamWithCredentials(server, keyBytes, &error);
    keyBytes.fill('\0');
    keyBytes.clear();
    if (!started) {
        setLastError(QStringLiteral("stream_start: ") + error);
        return false;
    }
    m_stream->beginPending(QStringLiteral("starting"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::stopStream()
{
    if (!available())
        return false;
    const QString state = m_stream->state();
    if (state == QLatin1String("stopped") || state == QLatin1String("failed"))
        return false;
    m_engine->stopStream();
    m_stream->beginPending(QStringLiteral("stopping"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::startReplay()
{
    if (!available()) {
        setLastError(QStringLiteral("replay_start: output FFI unavailable"));
        return false;
    }
    if (m_replay->state() == QLatin1String("running")
        || m_replay->state() == QLatin1String("starting")) {
        setLastError(QStringLiteral("replay_start: already starting/running"));
        return false;
    }
    const qint32 code = m_engine->replayStart();
    if (!isQueued(code)) {
        setLastError(QStringLiteral("replay_start: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return false;
    }
    m_replay->beginPending(QStringLiteral("starting"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::stopReplay()
{
    if (!available())
        return false;
    const QString state = m_replay->state();
    if (state == QLatin1String("stopped") || state == QLatin1String("failed"))
        return false;
    m_engine->replayStop();
    m_replay->beginPending(QStringLiteral("stopping"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::saveReplay()
{
    if (!available()) {
        setLastError(QStringLiteral("replay_save: output FFI unavailable"));
        return false;
    }
    if (m_replay->state() != QLatin1String("running")) {
        setLastError(QStringLiteral("replay_save: the replay buffer is not running"));
        return false;
    }
    QString path;
    const qint32 code = m_engine->replaySave(&path);
    if (!isQueued(code)) {
        setLastError(QStringLiteral("replay_save: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return false;
    }
    m_replay->setSavePath(path);
    m_lastError.clear();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::startVcam()
{
    if (!available()) {
        setLastError(QStringLiteral("vcam_start: output FFI unavailable"));
        return false;
    }
    if (m_vcam->state() == QLatin1String("running")
        || m_vcam->state() == QLatin1String("starting")) {
        setLastError(QStringLiteral("vcam_start: already starting/running"));
        return false;
    }
    const qint32 code = m_engine->vcamStart();
    if (!isQueued(code)) {
        setLastError(QStringLiteral("vcam_start: %1 - %2")
                         .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        return false;
    }
    m_vcam->beginPending(QStringLiteral("starting"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}

bool ControlsBridge::stopVcam()
{
    if (!available())
        return false;
    const QString state = m_vcam->state();
    if (state == QLatin1String("stopped") || state == QLatin1String("failed"))
        return false;
    m_engine->vcamStop();
    m_vcam->beginPending(QStringLiteral("stopping"));
    m_lastError.clear();
    emit outputsChanged();
    scheduleRefresh();
    return true;
}
