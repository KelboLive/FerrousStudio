#include "remotebridge.h"

#include "configbridge.h"
#include "enginebridge.h"

#include <QCoreApplication>
#include <QCryptographicHash>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonParseError>
#include <QVariant>

#include <cmath>
#include <cstring>

namespace {

constexpr int kTickMs = 33;            // 30 Hz poll of calls, state and events
constexpr int kStatusEvery = 8;        // status_json at ~4 Hz
constexpr int kSnapshotMs = 250;       // audio/outputs cache for the tracker
constexpr int kMaxMessage = 800;
constexpr int kMaxComment = 1000;
constexpr int kMaxEventData = 64 * 1024;

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString nativePath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

} // namespace

RemoteBridge::RemoteBridge(EngineBridge *engine, ConfigBridge *config, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
    , m_config(config)
{
    m_hostCall.call = &RemoteBridge::hostCallThunk;
    m_hostCall.user = this;

    m_timer.setInterval(kTickMs);
    m_timer.setTimerType(Qt::CoarseTimer);
    connect(&m_timer, &QTimer::timeout, this, &RemoteBridge::pump);

    if (m_config != nullptr) {
        connect(m_config, &ConfigBridge::fieldChanged, this,
                &RemoteBridge::onConfigFieldChanged);
        connect(m_config, &ConfigBridge::documentChanged, this,
                &RemoteBridge::onConfigDocumentChanged);
    }

    loadLibraries();
    if (available() && m_trackerNew != nullptr)
        m_tracker = m_trackerNew();

    syncFromConfig();
}

RemoteBridge::~RemoteBridge()
{
    stopServerInternal();
    if (m_tracker != nullptr && m_trackerFree != nullptr) {
        m_trackerFree(m_tracker);
        m_tracker = nullptr;
    }
    m_password.fill(QChar('\0'));
    m_activePasswordHash.fill(0);
}

bool RemoteBridge::available() const
{
    return m_remoteOk && m_dispatchOk;
}

QString RemoteBridge::statusText() const
{
    if (!available())
        return QStringLiteral("remote control unavailable");
    if (m_state == QLatin1String("running")) {
        const QString where = m_allowNetwork ? QStringLiteral("all interfaces")
                                             : QStringLiteral("this PC");
        return QStringLiteral("%1 · %2:%3 · %4 client%5")
            .arg(m_state)
            .arg(where)
            .arg(m_boundPort)
            .arg(m_clients)
            .arg(m_clients == 1 ? QString() : QStringLiteral("s"));
    }
    if (m_state == QLatin1String("failed") && !m_lastError.isEmpty())
        return QStringLiteral("failed · %1").arg(m_lastError);
    if (m_state == QLatin1String("starting"))
        return QStringLiteral("starting · port %1").arg(m_port);
    return QStringLiteral("stopped");
}

bool RemoteBridge::hasPassword() const
{
    return !m_password.isEmpty();
}

void RemoteBridge::loadLibraries()
{
    QStringList tried;
    loadRemote(&tried);
    loadDispatch(&tried);

    if (!available()) {
        if (m_detail.isEmpty()) {
            m_detail = QStringLiteral("ferrous remote control is unavailable. Tried:\n  %1\n"
                                      "Build the libraries with: cargo build --release "
                                      "-p ferrous-remote-ffi -p ferrous-remote-dispatch-ffi")
                           .arg(tried.join(QStringLiteral("\n  ")));
        }
        qWarning().noquote() << "[remote]" << m_detail;
        return;
    }

    qInfo().noquote() << "[remote] loaded" << nativePath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString << "| dispatch:"
                      << nativePath(m_dispatchLibraryPath);
}

bool RemoteBridge::loadRemote(QStringList *tried)
{
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_REMOTE_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_remote_ffi.dll"));
        candidates << path;
    }
    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_remote_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_remote_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_remote_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_remote_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried->append(nativePath(absolute));
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[remote] QLibrary load failed" << nativePath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (m_library == nullptr)
        return false;

    m_abiVersion = resolveAs<AbiVersionFn>(m_library, "ferrous_remote_abi_version");
    m_versionStringFn = resolveAs<VersionStringFn>(m_library, "ferrous_remote_version_string");
    m_lastErrorFn = resolveAs<LastErrorStringFn>(m_library, "ferrous_remote_last_error");
    m_stringFree = resolveAs<StringFreeFn>(m_library, "ferrous_remote_string_free");
    m_start = resolveAs<StartFn>(m_library, "ferrous_remote_start");
    m_pollState = resolveAs<PollStateFn>(m_library, "ferrous_remote_poll_state");
    m_statusJson = resolveAs<StatusJsonFn>(m_library, "ferrous_remote_status_json");
    m_pollCall = resolveAs<PollCallFn>(m_library, "ferrous_remote_poll_call");
    m_reply = resolveAs<ReplyFn>(m_library, "ferrous_remote_reply");
    m_emit = resolveAs<EmitFn>(m_library, "ferrous_remote_emit");
    m_stop = resolveAs<StopFn>(m_library, "ferrous_remote_stop");
    m_free = resolveAs<FreeFn>(m_library, "ferrous_remote_free");

    if (m_abiVersion == nullptr || m_lastErrorFn == nullptr || m_stringFree == nullptr) {
        m_detail = QStringLiteral("ferrous_remote_ffi.dll is missing its meta entry points: %1")
                       .arg(nativePath(m_libraryPath));
        return false;
    }

    const quint32 abi = m_abiVersion();
    if (abi != FERROUS_REMOTE_ABI_VERSION) {
        m_detail = QStringLiteral("ferrous_remote_ffi.dll ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_REMOTE_ABI_VERSION, 8, 16, QLatin1Char('0'));
        return false;
    }
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));

    QStringList missing;
    if (m_start == nullptr)
        missing << QStringLiteral("ferrous_remote_start");
    if (m_pollState == nullptr)
        missing << QStringLiteral("ferrous_remote_poll_state");
    if (m_statusJson == nullptr)
        missing << QStringLiteral("ferrous_remote_status_json");
    if (m_pollCall == nullptr)
        missing << QStringLiteral("ferrous_remote_poll_call");
    if (m_reply == nullptr)
        missing << QStringLiteral("ferrous_remote_reply");
    if (m_emit == nullptr)
        missing << QStringLiteral("ferrous_remote_emit");
    if (m_stop == nullptr)
        missing << QStringLiteral("ferrous_remote_stop");
    if (m_free == nullptr)
        missing << QStringLiteral("ferrous_remote_free");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("ferrous_remote_ffi.dll is missing: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        return false;
    }

    m_remoteOk = true;
    if (m_versionStringFn != nullptr)
        m_versionString = QString::fromUtf8(m_versionStringFn());
    return true;
}

bool RemoteBridge::loadDispatch(QStringList *tried)
{
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_REMOTE_DISPATCH_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_remote_dispatch_ffi.dll"));
        candidates << path;
    }
    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_remote_dispatch_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_remote_dispatch_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_remote_dispatch_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_remote_dispatch_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried->append(nativePath(absolute));
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[remote] QLibrary load failed" << nativePath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_dispatchLibrary = library;
        m_dispatchLibraryPath = absolute;
        break;
    }

    if (m_dispatchLibrary == nullptr)
        return false;

    m_dispatchAbiVersion =
        resolveAs<AbiVersionFn>(m_dispatchLibrary, "ferrous_remote_dispatch_ffi_abi_version");
    m_dispatchVersionString = resolveAs<VersionStringFn>(
        m_dispatchLibrary, "ferrous_remote_dispatch_ffi_version_string");
    m_dispatchJson =
        resolveAs<DispatchJsonFn>(m_dispatchLibrary, "ferrous_remote_dispatch_json");
    m_dispatchLastError = resolveAs<LastErrorStringFn>(
        m_dispatchLibrary, "ferrous_remote_dispatch_last_error");
    m_dispatchStringFree =
        resolveAs<StringFreeFn>(m_dispatchLibrary, "ferrous_remote_dispatch_string_free");
    m_trackerNew =
        resolveAs<TrackerNewFn>(m_dispatchLibrary, "ferrous_remote_tracker_new");
    m_trackerPoll =
        resolveAs<TrackerPollFn>(m_dispatchLibrary, "ferrous_remote_tracker_poll");
    m_trackerReset =
        resolveAs<TrackerResetFn>(m_dispatchLibrary, "ferrous_remote_tracker_reset");
    m_trackerFree =
        resolveAs<TrackerFreeFn>(m_dispatchLibrary, "ferrous_remote_tracker_free");

    if (m_dispatchAbiVersion == nullptr || m_dispatchLastError == nullptr
        || m_dispatchStringFree == nullptr) {
        m_detail = QStringLiteral(
                       "ferrous_remote_dispatch_ffi.dll is missing its meta entry points: %1")
                       .arg(nativePath(m_dispatchLibraryPath));
        return false;
    }

    const quint32 abi = m_dispatchAbiVersion();
    if (abi != FERROUS_DISPATCH_ABI_VERSION) {
        m_detail = QStringLiteral(
                       "ferrous_remote_dispatch_ffi.dll ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_DISPATCH_ABI_VERSION, 8, 16, QLatin1Char('0'));
        return false;
    }

    QStringList missing;
    if (m_dispatchJson == nullptr)
        missing << QStringLiteral("ferrous_remote_dispatch_json");
    if (m_trackerNew == nullptr)
        missing << QStringLiteral("ferrous_remote_tracker_new");
    if (m_trackerPoll == nullptr)
        missing << QStringLiteral("ferrous_remote_tracker_poll");
    if (m_trackerReset == nullptr)
        missing << QStringLiteral("ferrous_remote_tracker_reset");
    if (m_trackerFree == nullptr)
        missing << QStringLiteral("ferrous_remote_tracker_free");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("ferrous_remote_dispatch_ffi.dll is missing: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        return false;
    }

    m_dispatchOk = true;
    return true;
}

QString RemoteBridge::takeRemoteError() const
{
    if (m_lastErrorFn == nullptr)
        return QString();
    const char *message = m_lastErrorFn();
    return message != nullptr ? QString::fromUtf8(message) : QString();
}

QString RemoteBridge::takeDispatchError() const
{
    if (m_dispatchLastError == nullptr)
        return QString();
    const char *message = m_dispatchLastError();
    return message != nullptr ? QString::fromUtf8(message) : QString();
}

QString RemoteBridge::clip(const QString &text, int limit)
{
    if (text.size() <= limit)
        return text;
    return text.left(limit) + QStringLiteral("…");
}

void RemoteBridge::updateState(const QString &state, const QString &error)
{
    const QString nextError = clip(error, 400);
    if (m_state == state && m_lastError == nextError)
        return;
    m_state = state;
    m_lastError = nextError;
    emit stateChanged();
}

void RemoteBridge::setError(const QString &text)
{
    const QString next = clip(text, kMaxMessage);
    if (m_lastError == next)
        return;
    m_lastError = next;
    emit stateChanged();
}

bool RemoteBridge::startServer()
{
    if (!available()) {
        setError(m_detail.isEmpty() ? QStringLiteral("remote control is unavailable") : m_detail);
        return false;
    }
    if (m_handle != nullptr)
        stopServerInternal();

    if (m_allowNetwork && m_password.isEmpty()) {
        updateState(QStringLiteral("stopped"),
                    QStringLiteral("Network access needs a remote password."));
        return false;
    }

    QJsonObject config;
    config.insert(QStringLiteral("port"), m_port);
    config.insert(QStringLiteral("allow_network"), m_allowNetwork);
    if (!m_password.isEmpty())
        config.insert(QStringLiteral("password"), m_password);
    QByteArray document = QJsonDocument(config).toJson(QJsonDocument::Compact);

    FerrousRemote *handle = m_start(document.constData(), &RemoteBridge::wakeThunk, this);
    const QString failure = takeRemoteError();
    document.fill('\0');

    if (handle == nullptr) {
        m_boundPort = 0;
        m_clients = 0;
        m_enabled = false;
        updateState(QStringLiteral("failed"),
                    failure.isEmpty()
                        ? QStringLiteral("ferrous_remote_start rejected the configuration")
                        : failure);
        return false;
    }

    m_handle = handle;
    m_activePort = m_port;
    m_activeAllowNetwork = m_allowNetwork;
    m_activePasswordHash =
        m_password.isEmpty()
            ? QByteArray()
            : QCryptographicHash::hash(m_password.toUtf8(), QCryptographicHash::Sha256).toHex();
    m_boundPort = m_port;
    m_clients = 0;
    m_tick = 0;
    m_lastError.clear();
    m_state = QStringLiteral("starting");
    if (m_tracker != nullptr && m_trackerReset != nullptr)
        m_trackerReset(m_tracker);
    m_timer.start();
    emit stateChanged();
    refreshStatus();
    return true;
}

void RemoteBridge::stopServerInternal()
{
    m_timer.stop();
    if (m_handle != nullptr && m_free != nullptr) {
        // ferrous_remote_free stops the listener, answers every pending call
        // with a 500, waits for the wake callback to close and then releases
        // the handle. After it returns wakeThunk can never run again.
        m_free(m_handle);
        m_handle = nullptr;
    }
    if (m_tracker != nullptr && m_trackerReset != nullptr)
        m_trackerReset(m_tracker);
    m_boundPort = 0;
    m_clients = 0;
    m_activePort = -1;
    m_activeAllowNetwork = false;
    m_activePasswordHash.clear();
    m_lastEvents.clear();
    m_state = QStringLiteral("stopped");
    emit stateChanged();
}

void RemoteBridge::refreshStatus()
{
    if (m_handle == nullptr || m_statusJson == nullptr)
        return;
    char *raw = nullptr;
    const qint32 code = m_statusJson(m_handle, &raw);
    if (code != FERROUS_REMOTE_OK || raw == nullptr) {
        if (raw != nullptr && m_stringFree != nullptr)
            m_stringFree(raw);
        return;
    }
    const QJsonObject status = QJsonDocument::fromJson(QByteArray(raw)).object();
    if (m_stringFree != nullptr)
        m_stringFree(raw);

    bool changed = false;
    const QString state = status.value(QStringLiteral("state")).toString();
    if (!state.isEmpty() && state != m_state) {
        m_state = state;
        changed = true;
    }
    const int port = status.value(QStringLiteral("port")).toInt();
    if (port != m_boundPort) {
        m_boundPort = port;
        changed = true;
    }
    const int clients = status.value(QStringLiteral("clients")).toInt();
    if (clients != m_clients) {
        m_clients = clients;
        changed = true;
    }
    const int dropped = status.value(QStringLiteral("dropped_calls")).toInt();
    if (dropped > m_droppedCalls) {
        m_droppedCalls = dropped;
        emit countersChanged();
    }
    const QJsonValue error = status.value(QStringLiteral("last_error"));
    const QString errorText = error.isString() ? clip(error.toString(), 400) : QString();
    if (errorText != m_lastError) {
        m_lastError = errorText;
        changed = true;
    }
    if (changed)
        emit stateChanged();
}

void RemoteBridge::drainCalls()
{
    if (m_handle == nullptr || m_pollCall == nullptr || m_dispatchJson == nullptr)
        return;

    FerrousRemoteCall calls[16] = {};
    quint64 dropped = 0;
    int answered = 0;
    int count = 0;
    while ((count = m_pollCall(m_handle, calls, 16, &dropped)) > 0) {
        for (int i = 0; i < count; ++i) {
            char *reply = nullptr;
            const qint32 code =
                m_dispatchJson(calls[i].request_json, &m_hostCall, &reply);
            if (code == FERROUS_DISPATCH_OK && reply != nullptr) {
                m_reply(m_handle, calls[i].call_id, reply);
                m_dispatchStringFree(reply);
            } else {
                if (reply != nullptr)
                    m_dispatchStringFree(reply);
                QString why = takeDispatchError();
                if (why.isEmpty())
                    why = QStringLiteral("the request dispatcher failed (%1)").arg(code);
                const QJsonObject error { { QStringLiteral("ok"), false },
                                          { QStringLiteral("code"), 205 },
                                          { QStringLiteral("comment"),
                                            clip(why, kMaxComment) } };
                const QByteArray json =
                    QJsonDocument(error).toJson(QJsonDocument::Compact);
                m_reply(m_handle, calls[i].call_id, json.constData());
            }
            if (m_stringFree != nullptr)
                m_stringFree(calls[i].request_json);
            calls[i].request_json = nullptr;
            ++answered;
        }
        if (dropped > 0)
            m_droppedCalls += int(dropped);
    }
    if (answered > 0) {
        m_callCount += answered;
        emit countersChanged();
    }
}

void RemoteBridge::pollTracker()
{
    if (m_handle == nullptr || m_tracker == nullptr || m_trackerPoll == nullptr
        || m_emit == nullptr)
        return;

    char *raw = nullptr;
    const qint32 code = m_trackerPoll(m_tracker, &m_hostCall, &raw);
    if (code != FERROUS_DISPATCH_OK || raw == nullptr) {
        if (raw != nullptr)
            m_dispatchStringFree(raw);
        return;
    }

    const QJsonObject root = QJsonDocument::fromJson(QByteArray(raw)).object();
    m_dispatchStringFree(raw);
    const QJsonArray events = root.value(QStringLiteral("events")).toArray();
    if (events.isEmpty())
        return;

    QStringList types;
    for (const QJsonValue &value : events) {
        const QJsonObject event = value.toObject();
        const QString type = event.value(QStringLiteral("eventType")).toString();
        const qint64 intent =
            event.value(QStringLiteral("eventIntent")).toVariant().toLongLong();
        const QJsonValue data = event.value(QStringLiteral("eventData"));
        const QByteArray dataText =
            data.isUndefined() || data.isNull() ? QByteArrayLiteral("null") : jsonText(data);
        if (type.isEmpty() || dataText.size() > kMaxEventData)
            continue;
        if (m_emit(m_handle, type.toUtf8().constData(), quint64(intent),
                   dataText.constData())
            != FERROUS_REMOTE_OK) {
            continue;
        }
        types << type;
        ++m_eventCount;
    }
    if (!types.isEmpty()) {
        m_lastEvents = types.join(QStringLiteral(", "));
        emit countersChanged();
    }
}

void RemoteBridge::pump()
{
    if (m_handle == nullptr)
        return;

    const qint32 polled = m_pollState != nullptr ? m_pollState(m_handle) : -1;
    if (polled < 0) {
        setError(QStringLiteral("the remote control handle became invalid"));
        stopServerInternal();
        return;
    }

    QString state;
    switch (polled) {
    case FERROUS_REMOTE_STATE_STARTING:
        state = QStringLiteral("starting");
        break;
    case FERROUS_REMOTE_STATE_RUNNING:
        state = QStringLiteral("running");
        break;
    case FERROUS_REMOTE_STATE_FAILED:
        state = QStringLiteral("failed");
        break;
    case FERROUS_REMOTE_STATE_STOPPED:
        state = QStringLiteral("stopped");
        break;
    default:
        state = QStringLiteral("failed");
        break;
    }
    if (state != m_state) {
        m_state = state;
        refreshStatus();
        emit stateChanged();
    }

    if (polled == FERROUS_REMOTE_STATE_RUNNING) {
        drainCalls();
        pollTracker();
    }
    if (++m_tick % kStatusEvery == 0)
        refreshStatus();
}

void RemoteBridge::wakeThunk(void *user)
{
    auto *self = static_cast<RemoteBridge *>(user);
    if (self == nullptr)
        return;
    // The worker thread only posts; the functor is tied to `self` as its
    // context, so a wake queued while the bridge is destroyed is discarded.
    QMetaObject::invokeMethod(
        self, [self]() { self->pump(); }, Qt::QueuedConnection);
}

void RemoteBridge::onConfigFieldChanged(const QString &path)
{
    if (m_writingConfig)
        return;
    if (!path.startsWith(QStringLiteral("remote.")))
        return;
    syncFromConfig();
}

void RemoteBridge::onConfigDocumentChanged()
{
    syncFromConfig();
}

void RemoteBridge::syncFromConfig()
{
    int port = 4455;
    bool enabled = false;
    bool allow = false;
    QString password;

    if (m_config != nullptr && m_config->available()) {
        const QVariant portValue = m_config->value(QStringLiteral("remote.port"));
        if (portValue.isValid())
            port = portValue.toInt();
        const QVariant enabledValue = m_config->value(QStringLiteral("remote.enabled"));
        if (enabledValue.isValid())
            enabled = enabledValue.toBool();
        const QVariant allowValue = m_config->value(QStringLiteral("remote.allow_network"));
        if (allowValue.isValid())
            allow = allowValue.toBool();
        const QVariant passwordValue = m_config->value(QStringLiteral("remote.password"));
        if (passwordValue.isValid())
            password = passwordValue.toString();
    }

    if (port < 0 || port > 65535)
        port = 4455;

    const bool differed = port != m_port || allow != m_allowNetwork
                          || password != m_password;
    m_port = port;
    m_allowNetwork = allow;
    m_password = password;
    if (differed)
        emit configChanged();

    if (!enabled) {
        if (m_handle != nullptr)
            stopServerInternal();
        m_enabled = false;
        return;
    }

    if (allow && password.isEmpty()) {
        if (m_handle != nullptr)
            stopServerInternal();
        m_enabled = false;
        updateState(QStringLiteral("failed"),
                    QStringLiteral("The settings enable network access but no remote "
                                   "password is set; the server did not start."));
        return;
    }

    const QByteArray hash =
        password.isEmpty()
            ? QByteArray()
            : QCryptographicHash::hash(password.toUtf8(), QCryptographicHash::Sha256).toHex();
    const bool same = m_handle != nullptr && m_activePort == m_port
                      && m_activeAllowNetwork == m_allowNetwork
                      && m_activePasswordHash == hash;
    if (!same) {
        if (!startServer()) {
            m_enabled = false;
            return;
        }
    }
    m_enabled = true;
    emit stateChanged();
}

bool RemoteBridge::writeConfig(const QString &path, const QVariant &value)
{
    if (m_config == nullptr || !m_config->available())
        return false;
    m_writingConfig = true;
    const bool ok = m_config->setValue(path, value);
    m_writingConfig = false;
    return ok;
}

bool RemoteBridge::allowNetworkGuard(QString *reason) const
{
    if (m_password.isEmpty()) {
        if (reason != nullptr)
            *reason = QStringLiteral(
                "Network access needs a remote password. Set a password first, then "
                "enable network access.");
        return false;
    }
    return true;
}

bool RemoteBridge::setEnabled(bool on)
{
    if (!on) {
        stopServerInternal();
        m_enabled = false;
        writeConfig(QStringLiteral("remote.enabled"), false);
        emit stateChanged();
        return true;
    }

    if (m_enabled && m_handle != nullptr)
        return true;

    QString reason;
    if (m_allowNetwork && !allowNetworkGuard(&reason)) {
        setError(reason);
        emit allowNetworkRejected(reason);
        m_enabled = false;
        emit stateChanged();
        return false;
    }
    if (!startServer()) {
        m_enabled = false;
        emit stateChanged();
        return false;
    }
    m_enabled = true;
    writeConfig(QStringLiteral("remote.enabled"), true);
    emit stateChanged();
    return true;
}

bool RemoteBridge::setPort(int port)
{
    if (port < 0 || port > 65535) {
        setError(QStringLiteral("Port must be 0 (let the OS choose) or 1 to 65535."));
        return false;
    }
    if (port == m_port)
        return true;
    m_port = port;
    // The settings schema accepts 1024..65535. Port 0 is the evidence/tooling
    // "pick a free port" path and is deliberately not written back.
    if (port >= 1024)
        writeConfig(QStringLiteral("remote.port"), port);
    emit configChanged();
    if (m_handle != nullptr) {
        if (!startServer()) {
            m_enabled = false;
            emit stateChanged();
            return false;
        }
        writeConfig(QStringLiteral("remote.enabled"), true);
        emit stateChanged();
    }
    return true;
}

bool RemoteBridge::applyPassword(const QString &password)
{
    if (password.isEmpty())
        return true; // the masked field leaves the stored password alone
    m_password = password;
    writeConfig(QStringLiteral("remote.password"), password);
    emit configChanged();
    if (m_handle != nullptr) {
        if (!startServer()) {
            m_enabled = false;
            emit stateChanged();
            return false;
        }
        emit stateChanged();
    }
    return true;
}

bool RemoteBridge::clearPassword()
{
    if (m_allowNetwork) {
        const QString reason =
            QStringLiteral("Turn off network access before clearing the remote password.");
        setError(reason);
        emit allowNetworkRejected(reason);
        return false;
    }
    m_password.clear();
    writeConfig(QStringLiteral("remote.password"), QString());
    emit configChanged();
    if (m_handle != nullptr) {
        if (!startServer()) {
            m_enabled = false;
            emit stateChanged();
            return false;
        }
        emit stateChanged();
    }
    return true;
}

bool RemoteBridge::setAllowNetwork(bool allow)
{
    if (allow == m_allowNetwork)
        return true;
    if (allow) {
        QString reason;
        if (!allowNetworkGuard(&reason)) {
            setError(reason);
            emit allowNetworkRejected(reason);
            return false;
        }
    }
    m_allowNetwork = allow;
    writeConfig(QStringLiteral("remote.allow_network"), allow);
    emit configChanged();
    if (m_handle != nullptr) {
        if (!startServer()) {
            m_enabled = false;
            emit stateChanged();
            return false;
        }
        emit stateChanged();
    }
    return true;
}

void RemoteBridge::stopServer()
{
    setEnabled(false);
}

bool RemoteBridge::restart()
{
    if (!available()) {
        setError(m_detail);
        return false;
    }
    if (!startServer())
        return false;
    m_enabled = true;
    writeConfig(QStringLiteral("remote.enabled"), true);
    emit stateChanged();
    return true;
}

void RemoteBridge::reloadConfig()
{
    syncFromConfig();
}

QString RemoteBridge::verifyReport() const
{
    QJsonObject report;
    report.insert(QStringLiteral("available"), available());
    report.insert(QStringLiteral("state"), m_state);
    report.insert(QStringLiteral("port"), m_port);
    report.insert(QStringLiteral("boundPort"), m_boundPort);
    report.insert(QStringLiteral("clients"), m_clients);
    report.insert(QStringLiteral("hasPassword"), hasPassword());
    report.insert(QStringLiteral("allowNetwork"), m_allowNetwork);
    report.insert(QStringLiteral("calls"), m_callCount);
    report.insert(QStringLiteral("dropped"), m_droppedCalls);
    report.insert(QStringLiteral("events"), m_eventCount);
    report.insert(QStringLiteral("lastEvents"), m_lastEvents);
    report.insert(QStringLiteral("library"), nativePath(m_libraryPath));
    report.insert(QStringLiteral("dispatch"), nativePath(m_dispatchLibraryPath));
    report.insert(QStringLiteral("lastError"), m_lastError);
    return QString::fromUtf8(QJsonDocument(report).toJson(QJsonDocument::Compact));
}

QString RemoteBridge::dispatchForVerify(const QString &requestJson)
{
    if (m_dispatchJson == nullptr)
        return QStringLiteral("{\"ok\":false,\"code\":205,"
                              "\"comment\":\"the dispatch library is unavailable\"}");
    const QByteArray request = requestJson.toUtf8();
    char *reply = nullptr;
    const qint32 code = m_dispatchJson(request.constData(), &m_hostCall, &reply);
    if (code != FERROUS_DISPATCH_OK || reply == nullptr) {
        if (reply != nullptr)
            m_dispatchStringFree(reply);
        QString why = takeDispatchError();
        if (why.isEmpty())
            why = QStringLiteral("the dispatcher failed (%1)").arg(code);
        QJsonObject error { { QStringLiteral("ok"), false },
                            { QStringLiteral("code"), 205 },
                            { QStringLiteral("comment"), clip(why, kMaxComment) } };
        return QString::fromUtf8(QJsonDocument(error).toJson(QJsonDocument::Compact));
    }
    const QString text = QString::fromUtf8(reply);
    m_dispatchStringFree(reply);
    return text;
}

// ---------------------------------------------------------------------------
// Host callback (runs on the GUI thread, from the dispatcher)
// ---------------------------------------------------------------------------

qint32 RemoteBridge::hostCallThunk(void *user, const char *op, const char *argsJson,
                                   char *result, quint32 capacity)
{
    auto *self = static_cast<RemoteBridge *>(user);
    if (self == nullptr)
        return writeError(result, capacity, QStringLiteral("the host callback has no bridge"));
    return self->handleHostOp(op, argsJson, result, capacity);
}

qint32 RemoteBridge::writeError(char *result, quint32 capacity, const QString &message)
{
    const QByteArray text = clip(message, kMaxMessage).toUtf8();
    if (result != nullptr && capacity > 0) {
        const int count = qMin(text.size(), int(capacity) - 1);
        if (count > 0)
            std::memcpy(result, text.constData(), size_t(count));
        result[count] = '\0';
    }
    return -1;
}

bool RemoteBridge::writeJson(char *result, quint32 capacity, const QByteArray &json,
                             QString *error)
{
    if (result == nullptr || capacity == 0) {
        if (error != nullptr)
            *error = QStringLiteral("the host result buffer is missing");
        return false;
    }
    if (quint32(json.size()) >= capacity) {
        if (error != nullptr)
            *error = QStringLiteral("the host result is %1 bytes; the dispatcher's buffer "
                                    "holds 64 KiB")
                         .arg(json.size());
        return false;
    }
    if (!json.isEmpty())
        std::memcpy(result, json.constData(), size_t(json.size()));
    result[json.size()] = '\0';
    return true;
}

QByteArray RemoteBridge::jsonText(const QJsonValue &value)
{
    if (value.isUndefined())
        return QByteArrayLiteral("null");
    const QByteArray array =
        QJsonDocument(QJsonArray { value }).toJson(QJsonDocument::Compact);
    if (array.size() >= 2 && array.startsWith('[') && array.endsWith(']'))
        return array.mid(1, array.size() - 2);
    return array;
}

QJsonObject RemoteBridge::collection() const
{
    if (m_engine == nullptr)
        return QJsonObject();
    const QString text = m_engine->collectionJson();
    if (text.isEmpty())
        return QJsonObject();
    QJsonParseError error {};
    const QJsonDocument document = QJsonDocument::fromJson(text.toUtf8(), &error);
    if (error.error != QJsonParseError::NoError || !document.isObject())
        return QJsonObject();
    return document.object();
}

QJsonArray RemoteBridge::scenesJson() const
{
    QJsonArray out;
    const QJsonArray scenes = collection().value(QStringLiteral("scenes")).toArray();
    for (const QJsonValue &value : scenes) {
        const QJsonObject scene = value.toObject();
        QJsonArray items;
        const QJsonArray sourceItems = scene.value(QStringLiteral("items")).toArray();
        for (const QJsonValue &itemValue : sourceItems) {
            const QJsonObject item = itemValue.toObject();
            const QJsonValue source = item.value(QStringLiteral("source"));
            if (!source.isObject())
                continue;
            QJsonObject row;
            row.insert(QStringLiteral("id"), item.value(QStringLiteral("id")));
            row.insert(QStringLiteral("name"), item.value(QStringLiteral("name")).toString());
            row.insert(QStringLiteral("visible"), item.value(QStringLiteral("visible")).toBool(true));
            row.insert(QStringLiteral("locked"), item.value(QStringLiteral("locked")).toBool(false));
            row.insert(QStringLiteral("source"), source);
            items.append(row);
        }
        QJsonObject row;
        row.insert(QStringLiteral("name"), scene.value(QStringLiteral("name")).toString());
        row.insert(QStringLiteral("items"), items);
        out.append(row);
    }
    return out;
}

QJsonValue RemoteBridge::programSceneJson() const
{
    const QJsonObject root = collection();
    const QJsonArray scenes = root.value(QStringLiteral("scenes")).toArray();
    if (scenes.isEmpty())
        return QJsonValue(QJsonValue::Null);
    int current = root.value(QStringLiteral("current")).toInt(0);
    current = qBound(0, current, scenes.size() - 1);
    return QJsonValue(scenes.at(current).toObject().value(QStringLiteral("name")).toString());
}

QJsonArray RemoteBridge::audioInputsJson()
{
    if (m_audioCacheAge.isValid() && m_audioCacheAge.elapsed() < kSnapshotMs)
        return QJsonDocument::fromJson(m_audioCacheJson).array();

    QJsonArray out;
    m_audioIdByName.clear();
    m_audioIds.clear();

    QString text;
    if (m_engine != nullptr && m_engine->running() && m_engine->audioFfiAvailable()
        && m_engine->audioStateJson(&text) == FERROUS_OK) {
        const QJsonObject root = QJsonDocument::fromJson(text.toUtf8()).object();
        const QJsonArray channels = root.value(QStringLiteral("channels")).toArray();
        for (const QJsonValue &value : channels) {
            const QJsonObject channel = value.toObject();
            const QString id = channel.value(QStringLiteral("id")).toString();
            const QString name = channel.value(QStringLiteral("name")).toString();
            if (id.isEmpty())
                continue;
            QJsonObject row;
            row.insert(QStringLiteral("id"), id);
            row.insert(QStringLiteral("name"), name.isEmpty() ? id : name);
            row.insert(QStringLiteral("muted"),
                       channel.value(QStringLiteral("muted")).toBool(false));
            row.insert(QStringLiteral("volume"),
                       channel.value(QStringLiteral("volume")).toDouble(1.0));
            out.append(row);
            m_audioIdByName.insert(name.isEmpty() ? id : name, id);
            m_audioIdByName.insert(id, id);
            if (!m_audioIds.contains(id))
                m_audioIds << id;
        }
    }

    m_audioCacheJson = QJsonDocument(out).toJson(QJsonDocument::Compact);
    m_audioCacheAge.restart();
    return out;
}

QJsonObject RemoteBridge::outputsJson()
{
    if (m_outputsCacheAge.isValid() && m_outputsCacheAge.elapsed() < kSnapshotMs)
        return QJsonDocument::fromJson(m_outputsCacheJson).object();

    QJsonObject out;
    QString text;
    if (m_engine != nullptr && m_engine->running() && m_engine->outputFfiAvailable()
        && m_engine->outputsJson(&text) == FERROUS_OK) {
        const QJsonObject root = QJsonDocument::fromJson(text.toUtf8()).object();
        auto slot = [](const QJsonObject &source) {
            QJsonObject row;
            row.insert(QStringLiteral("active"),
                       source.value(QStringLiteral("active")).toBool(false));
            row.insert(QStringLiteral("reconnecting"),
                       source.value(QStringLiteral("reconnecting")).toBool(false));
            const double seconds = source.value(QStringLiteral("elapsed_secs")).toDouble(0.0);
            row.insert(QStringLiteral("elapsed_ms"),
                       qint64(std::llround(seconds * 1000.0)));
            row.insert(QStringLiteral("frames_skipped"),
                       qint64(source.value(QStringLiteral("frames_skipped")).toDouble(0.0)));
            row.insert(QStringLiteral("frames_written"),
                       qint64(source.value(QStringLiteral("frames")).toDouble(0.0)));
            const QJsonValue path = source.value(QStringLiteral("path"));
            row.insert(QStringLiteral("path"),
                       path.isString() ? path : QJsonValue(QJsonValue::Null));
            return row;
        };
        out.insert(QStringLiteral("recording"), slot(root.value(QStringLiteral("record")).toObject()));
        out.insert(QStringLiteral("streaming"), slot(root.value(QStringLiteral("stream")).toObject()));
        out.insert(QStringLiteral("replay_active"),
                   root.value(QStringLiteral("replay")).toObject()
                       .value(QStringLiteral("active")).toBool(false));
        out.insert(QStringLiteral("vcam_active"),
                   root.value(QStringLiteral("vcam")).toObject()
                       .value(QStringLiteral("active")).toBool(false));
    }

    m_outputsCacheJson = QJsonDocument(out).toJson(QJsonDocument::Compact);
    m_outputsCacheAge.restart();
    return out;
}

bool RemoteBridge::resolveAudioId(const QString &name, QString *id) const
{
    if (id == nullptr)
        return false;
    if (m_audioIdByName.contains(name)) {
        *id = m_audioIdByName.value(name);
        return true;
    }
    return false;
}

bool RemoteBridge::findSceneItem(const QString &sceneName, qulonglong id,
                                 QJsonObject *item) const
{
    const QJsonArray scenes = collection().value(QStringLiteral("scenes")).toArray();
    for (const QJsonValue &sceneValue : scenes) {
        const QJsonObject scene = sceneValue.toObject();
        if (scene.value(QStringLiteral("name")).toString() != sceneName)
            continue;
        const QJsonArray items = scene.value(QStringLiteral("items")).toArray();
        for (const QJsonValue &itemValue : items) {
            const QJsonObject candidate = itemValue.toObject();
            if (candidate.value(QStringLiteral("id")).toVariant().toULongLong() != id)
                continue;
            if (item != nullptr)
                *item = candidate;
            return true;
        }
        return false;
    }
    return false;
}

bool RemoteBridge::findFirstInputItem(const QString &name, qulonglong *id,
                                      QJsonObject *item) const
{
    const QJsonArray scenes = collection().value(QStringLiteral("scenes")).toArray();
    for (const QJsonValue &sceneValue : scenes) {
        const QJsonObject scene = sceneValue.toObject();
        const QJsonArray items = scene.value(QStringLiteral("items")).toArray();
        for (const QJsonValue &itemValue : items) {
            const QJsonObject candidate = itemValue.toObject();
            if (candidate.value(QStringLiteral("name")).toString() != name)
                continue;
            if (id != nullptr)
                *id = candidate.value(QStringLiteral("id")).toVariant().toULongLong();
            if (item != nullptr)
                *item = candidate;
            return true;
        }
    }
    return false;
}

qint32 RemoteBridge::handleHostOp(const char *opPointer, const char *argsPointer,
                                  char *result, quint32 capacity)
{
    const QString op = QString::fromUtf8(opPointer != nullptr ? opPointer : "");
    QJsonObject args;
    if (argsPointer != nullptr) {
        const QJsonDocument document =
            QJsonDocument::fromJson(QByteArray(argsPointer));
        if (document.isObject())
            args = document.object();
    }

    auto respond = [&](const QJsonValue &value) -> qint32 {
        const QByteArray json = jsonText(value);
        QString error;
        if (!writeJson(result, capacity, json, &error))
            return writeError(result, capacity, error);
        return json.size();
    };

    auto engineReady = [&]() -> bool {
        return m_engine != nullptr && m_engine->running();
    };

    auto hostError = [&](const QString &message) -> qint32 {
        return writeError(result, capacity, message);
    };

    // ---- reads ------------------------------------------------------------
    if (op == QLatin1String("app_version")) {
        QString version = QCoreApplication::applicationVersion();
        if (version.isEmpty())
            version = QStringLiteral("0.2.0");
        return respond(QJsonValue(version));
    }

    if (op == QLatin1String("stats")) {
        QJsonObject stats { { QStringLiteral("fps"), 0.0 },
                            { QStringLiteral("render_ms"), 0.0 },
                            { QStringLiteral("lagged_frames"), 0 } };
        QString text;
        if (m_engine != nullptr && m_engine->running() && m_engine->statsFfiAvailable()
            && m_engine->statsJson(&text) == FERROUS_OK) {
            const QJsonObject root = QJsonDocument::fromJson(text.toUtf8()).object();
            stats.insert(QStringLiteral("fps"),
                         root.value(QStringLiteral("fps")).toDouble(0.0));
            stats.insert(QStringLiteral("render_ms"),
                         root.value(QStringLiteral("render_ms")).toDouble(0.0));
            stats.insert(QStringLiteral("lagged_frames"),
                         qint64(root.value(QStringLiteral("lagged_frames")).toDouble(0.0)));
        }
        return respond(stats);
    }

    if (op == QLatin1String("scenes"))
        return respond(scenesJson());

    if (op == QLatin1String("program_scene"))
        return respond(programSceneJson());

    if (op == QLatin1String("studio")) {
        // The Qt shell has no preview/program pair. Reporting "off" is a fact,
        // not a fake success: SetStudioModeEnabled/SetCurrentPreviewScene/
        // TriggerStudioModeTransition answer 205 below.
        QJsonObject studio { { QStringLiteral("enabled"), false },
                             { QStringLiteral("preview"), QJsonValue(QJsonValue::Null) } };
        return respond(studio);
    }

    if (op == QLatin1String("audio_inputs"))
        return respond(audioInputsJson());

    if (op == QLatin1String("outputs"))
        return respond(outputsJson());

    // ---- actions ----------------------------------------------------------
    if (op == QLatin1String("set_program_scene")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        const QString name = args.value(QStringLiteral("name")).toString();
        const QJsonArray scenes = collection().value(QStringLiteral("scenes")).toArray();
        int index = -1;
        for (int i = 0; i < scenes.size(); ++i) {
            if (scenes.at(i).toObject().value(QStringLiteral("name")).toString() == name) {
                index = i;
                break;
            }
        }
        if (index < 0)
            return hostError(QStringLiteral("scene '%1' does not exist").arg(name));
        if (!m_engine->setActiveScene(index)) {
            const QString why = m_engine->lastError();
            return hostError(why.isEmpty()
                                 ? QStringLiteral("the engine refused to switch the program scene")
                                 : why);
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("set_studio_mode") || op == QLatin1String("set_preview_scene")
        || op == QLatin1String("transition")) {
        return hostError(QStringLiteral(
            "studio mode is not available in the Ferrous Qt shell (there is no "
            "preview/program scene pair yet), so %1 cannot be performed")
                             .arg(op));
    }

    if (op == QLatin1String("set_scene_item_enabled")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        const QString scene = args.value(QStringLiteral("scene")).toString();
        const qulonglong id =
            args.value(QStringLiteral("item_id")).toVariant().toULongLong();
        const bool enabled = args.value(QStringLiteral("enabled")).toBool(false);
        if (!findSceneItem(scene, id, nullptr)) {
            return hostError(QStringLiteral("scene item %1 was not found in scene '%2'")
                                 .arg(id)
                                 .arg(scene));
        }
        if (!m_engine->setSourceVisible(id, enabled)) {
            const QString why = m_engine->lastError();
            return hostError(why.isEmpty()
                                 ? QStringLiteral("the engine refused to change the scene item")
                                 : why);
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("set_input_source")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        const QString input = args.value(QStringLiteral("input")).toString();
        const QJsonValue source = args.value(QStringLiteral("source"));
        if (!source.isObject())
            return hostError(QStringLiteral("the input source settings are missing"));
        qulonglong id = 0;
        if (!findFirstInputItem(input, &id, nullptr)) {
            return hostError(QStringLiteral("input '%1' does not exist in any scene").arg(input));
        }
        const QJsonObject patch { { QStringLiteral("source"), source } };
        const QByteArray item =
            QJsonDocument(patch).toJson(QJsonDocument::Compact);
        if (!m_engine->updateSourceJson(id, QString::fromUtf8(item))) {
            const QString why = m_engine->lastError();
            return hostError(why.isEmpty()
                                 ? QStringLiteral("the engine refused to update the input")
                                 : why);
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("set_input_muted")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        const QString input = args.value(QStringLiteral("input")).toString();
        const bool muted = args.value(QStringLiteral("muted")).toBool(false);
        audioInputsJson();
        QString id;
        if (!resolveAudioId(input, &id)) {
            return hostError(QStringLiteral("input '%1' is not a mixer channel").arg(input));
        }
        const qint32 code = m_engine->audioSetMuted(id, muted);
        if (code != FERROUS_OK) {
            return hostError(QStringLiteral("ferrous_audio_set_muted failed (%1): %2")
                                 .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("set_input_volume")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        const QString input = args.value(QStringLiteral("input")).toString();
        const double mul = args.value(QStringLiteral("mul")).toDouble(1.0);
        if (!std::isfinite(mul))
            return hostError(QStringLiteral("the volume is not a finite number"));
        audioInputsJson();
        QString id;
        if (!resolveAudioId(input, &id)) {
            return hostError(QStringLiteral("input '%1' is not a mixer channel").arg(input));
        }
        const qint32 code = m_engine->audioSetVolume(id, float(mul));
        if (code != FERROUS_OK) {
            return hostError(QStringLiteral("ferrous_audio_set_volume failed (%1): %2")
                                 .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("set_recording") || op == QLatin1String("set_streaming")
        || op == QLatin1String("set_replay_buffer")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        if (!m_engine->outputFfiAvailable())
            return hostError(QStringLiteral("ferrous_ffi.dll has no output exports; rebuild "
                                            "with cargo build --release -p ferrous-ffi"));
        const bool on = args.value(QStringLiteral("on")).toBool(false);
        if (op == QLatin1String("set_recording")) {
            if (on) {
                QString path;
                const qint32 code = m_engine->recordStart(&path);
                if (code != FERROUS_OK) {
                    return hostError(QStringLiteral("ferrous_record_start failed (%1): %2")
                                         .arg(EngineBridge::codeName(code),
                                              m_engine->ffiError()));
                }
            } else {
                m_engine->recordStop();
            }
        } else if (op == QLatin1String("set_streaming")) {
            if (on) {
                const qint32 code = m_engine->streamStartJson(QStringLiteral("{}"));
                if (code != FERROUS_OK) {
                    return hostError(QStringLiteral("ferrous_stream_start failed (%1): %2")
                                         .arg(EngineBridge::codeName(code),
                                              m_engine->ffiError()));
                }
            } else {
                m_engine->stopStream();
            }
        } else {
            if (on) {
                const qint32 code = m_engine->replayStart();
                if (code != FERROUS_OK) {
                    return hostError(QStringLiteral("ferrous_replay_start failed (%1): %2")
                                         .arg(EngineBridge::codeName(code),
                                              m_engine->ffiError()));
                }
            } else {
                m_engine->replayStop();
            }
        }
        // FERROUS_OK means "queued", not "running": the reply only says the
        // engine accepted the request, exactly like the Controls dock buttons.
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("save_replay")) {
        if (!engineReady())
            return hostError(QStringLiteral("the engine is not running"));
        if (!m_engine->outputFfiAvailable())
            return hostError(QStringLiteral("ferrous_ffi.dll has no output exports; rebuild "
                                            "with cargo build --release -p ferrous-ffi"));
        QString path;
        const qint32 code = m_engine->replaySave(&path);
        if (code != FERROUS_OK) {
            return hostError(QStringLiteral("ferrous_replay_save failed (%1): %2")
                                 .arg(EngineBridge::codeName(code), m_engine->ffiError()));
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    if (op == QLatin1String("broadcast_custom_event")) {
        if (m_handle == nullptr || m_state != QLatin1String("running") || m_emit == nullptr)
            return hostError(QStringLiteral("remote control is not running"));
        const QJsonValue data = args.value(QStringLiteral("data"));
        if (!data.isNull() && !data.isObject())
            return hostError(QStringLiteral("CustomEvent data must be a JSON object or null"));
        const QByteArray text = data.isNull() ? QByteArrayLiteral("null") : jsonText(data);
        if (text.size() > kMaxEventData)
            return hostError(QStringLiteral("CustomEvent data is larger than 64 KiB"));
        const qint32 code =
            m_emit(m_handle, "CustomEvent", 1, text.constData());
        if (code != FERROUS_REMOTE_OK) {
            return hostError(QStringLiteral("ferrous_remote_emit failed (%1)").arg(code));
        }
        return respond(QJsonValue(QJsonValue::Null));
    }

    return hostError(QStringLiteral("unknown host operation '%1'").arg(op));
}
