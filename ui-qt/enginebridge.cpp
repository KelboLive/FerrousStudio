#include "enginebridge.h"
#include "filterpreviewitem.h"
#include "multiviewtextureitem.h"
#include "profilestore.h"

#include <QCoreApplication>
#include <QColor>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QEvent>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QMutexLocker>
#include <QPointer>
#include <QQuickItem>
#include <QQuickWindow>
#include <QRunnable>
#include <QSharedPointer>
#include <QSaveFile>
#include <QStandardPaths>
#include <QStringList>
#include <QThreadPool>
#include <QTime>
#include <QWindow>

#ifdef Q_OS_WIN
#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <dwmapi.h>
#include <windows.h>
#endif

#include <algorithm>
#include <utility>
#include <cmath>
#include <cstring>

namespace {

constexpr auto kDllName = "ferrous_ffi.dll";
constexpr int kPollIntervalMs = 20;   // 50 Hz on the GUI thread
constexpr int kMaxEventsPerTick = 64; // keep one timer tick bounded
constexpr int kEventLogLimit = 100;

// The occlusion evidence line is opt-in: FERROUS_OCCLUSION_LOG (or FERROUS_PERF_LOG, which is
// already the preview-cadence evidence switch) turns it on. Never set in normal use.
bool occlusionLogEnabled()
{
    static const bool enabled = qEnvironmentVariableIsSet("FERROUS_OCCLUSION_LOG")
                                || qEnvironmentVariableIsSet("FERROUS_PERF_LOG");
    return enabled;
}

QString native(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

// DWM's cloaked flag: set for a window DWM is not showing at all (another virtual desktop, a
// suspended/cloaked host, one hidden through the shell's own cloaking API). It is *not* coverage by
// another window, and the documentation calls it not-for-general-use, but it is the only cheap,
// read-only platform answer for "DWM is hiding this window". Called on the GUI thread only, and
// only from the exposure poll (2 Hz while an owner has asked for a ring), so the call rate is
// bounded; the handle already exists (the window is shown) and the call is a user-mode query.
bool dwmCloaked(QWindow *window, bool *known)
{
    *known = false;
#ifdef Q_OS_WIN
    if (window == nullptr)
        return false;
    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (hwnd == nullptr)
        return false;
    DWORD cloaked = 0;
    if (SUCCEEDED(DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &cloaked, sizeof(cloaked)))) {
        *known = true;
        return cloaked != 0;
    }
#else
    Q_UNUSED(window);
#endif
    return false;
}


// JSON string escaping for the per-session stream credentials. The key must
// never be copied into a QString or a log line; this works on the raw UTF-8
// bytes and the caller wipes the resulting document after the FFI call.
QByteArray escapedJson(const QByteArray &utf8)
{
    QByteArray out;
    out.reserve(utf8.size() + 8);
    for (const char c : utf8) {
        switch (c) {
        case '"': out += "\\\""; break;
        case '\\': out += "\\\\"; break;
        case '\b': out += "\\b"; break;
        case '\f': out += "\\f"; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        case '\t': out += "\\t"; break;
        default:
            if (static_cast<unsigned char>(c) < 0x20) {
                static const char hex[] = "0123456789abcdef";
                out += "\\u00";
                out += hex[(c >> 4) & 0x0f];
                out += hex[c & 0x0f];
            } else {
                out += c;
            }
            break;
        }
    }
    return out;
}

// The live settings document's destinations as the session map the stream
// entry point accepts: {"Name": ["server", "key"], ...}. The engine matches a
// destination by name; a caller-supplied pair wins so a per-session key is not
// replaced by the saved one. Every name/server/key is escaped here, and the
// resulting document is wiped by the caller after the FFI has copied it.
QByteArray destinationsFromSettings(const QString &settingsJson,
                                   const QJsonObject &overrides)
{
    QByteArray out("{");
    bool first = true;
    QStringList seen;

    const auto append = [&out, &first, &seen](const QString &name, const QString &server,
                                              const QString &key) {
        if (name.isEmpty() || seen.contains(name))
            return;
        seen.append(name);
        if (!first)
            out += ',';
        first = false;
        out += '"';
        out += escapedJson(name.toUtf8());
        out += "\":[\"";
        out += escapedJson(server.toUtf8());
        out += "\",\"";
        out += escapedJson(key.toUtf8());
        out += "\"]";
    };

    for (auto it = overrides.begin(); it != overrides.end(); ++it) {
        const QJsonArray pair = it.value().toArray();
        if (pair.size() < 2)
            continue;
        append(it.key(), pair.at(0).toString(), pair.at(1).toString());
    }

    const QJsonDocument document = QJsonDocument::fromJson(settingsJson.toUtf8());
    if (document.isObject()) {
        const QJsonArray destinations =
            document.object().value(QStringLiteral("destinations")).toArray();
        for (const QJsonValue &value : destinations) {
            const QJsonObject destination = value.toObject();
            append(destination.value(QStringLiteral("name")).toString(),
                   destination.value(QStringLiteral("server")).toString(),
                   destination.value(QStringLiteral("key")).toString());
        }
    }

    out += '}';
    return out;
}

// A stream session document with the live settings destinations in it. The
// caller's `main` (and any destination it supplied) is kept; a missing
// `main` is left missing so the engine uses the saved server and key.
QByteArray sessionWithDestinations(const QString &sessionJson, const QString &settingsJson)
{
    QJsonParseError parseError{};
    const QJsonDocument parsed = QJsonDocument::fromJson(sessionJson.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !parsed.isObject())
        return sessionJson.toUtf8();

    QJsonObject session = parsed.object();
    const QJsonObject overrides = session.value(QStringLiteral("destinations")).toObject();
    session.remove(QStringLiteral("destinations"));

    QByteArray out = QJsonDocument(session).toJson(QJsonDocument::Compact);
    if (!out.endsWith('}'))
        return sessionJson.toUtf8();
    const bool empty = out == QByteArrayLiteral("{}");
    out.chop(1);
    if (!empty)
        out += ',';
    out += "\"destinations\":";
    out += destinationsFromSettings(settingsJson, overrides);
    out += '}';
    return out;
}

QString codeText(qint32 code)
{
    switch (code) {
    case FERROUS_OK: return QStringLiteral("OK");
    case FERROUS_E_INVALID: return QStringLiteral("invalid (-1)");
    case FERROUS_E_NOT_RUNNING: return QStringLiteral("not running (-2)");
    case FERROUS_E_BUSY: return QStringLiteral("busy (-3)");
    case FERROUS_E_ENGINE: return QStringLiteral("engine (-4)");
    case FERROUS_E_PANIC: return QStringLiteral("panic (-5)");
    case FERROUS_E_UNSUPPORTED: return QStringLiteral("unsupported (-6)");
    case FERROUS_E_TIMEOUT: return QStringLiteral("timeout (-7)");
    case FERROUS_E_AGAIN: return QStringLiteral("again (-8)");
    default: return QStringLiteral("code %1").arg(code);
    }
}

QString eventKindName(int kind)
{
    switch (kind) {
    case FERROUS_EV_INFO: return QStringLiteral("info");
    case FERROUS_EV_ERROR: return QStringLiteral("error");
    case FERROUS_EV_OUTPUT_STARTED: return QStringLiteral("output_started");
    case FERROUS_EV_OUTPUT_STOPPED: return QStringLiteral("output_stopped");
    case FERROUS_EV_SOURCE_ERROR: return QStringLiteral("source_error");
    case FERROUS_EV_PREVIEW_READY: return QStringLiteral("preview_ready");
    case FERROUS_EV_DEVICE_LOST: return QStringLiteral("device_lost");
    case FERROUS_EV_ENGINE_STARTED: return QStringLiteral("engine_started");
    case FERROUS_EV_ENGINE_START_FAILED: return QStringLiteral("engine_start_failed");
    case FERROUS_EV_SETTINGS_APPLIED: return QStringLiteral("settings_applied");
    case FERROUS_EV_SETTINGS_FAILED: return QStringLiteral("settings_failed");
    case FERROUS_EV_EVENTS_DROPPED: return QStringLiteral("events_dropped");
    default: return QStringLiteral("event_%1").arg(kind);
    }
}

bool isErrorEvent(int kind)
{
    return kind == FERROUS_EV_ERROR
        || kind == FERROUS_EV_SOURCE_ERROR
        || kind == FERROUS_EV_DEVICE_LOST
        || kind == FERROUS_EV_ENGINE_START_FAILED
        || kind == FERROUS_EV_SETTINGS_FAILED;
}

QString abiText(quint32 version)
{
    const quint32 major = (version >> 16) & 0xffffu;
    const quint32 minor = version & 0xffffu;
    return minor == 0 ? QString::number(major)
                      : QStringLiteral("%1.%2").arg(major).arg(minor);
}

// --- raw JSON spans ---------------------------------------------------------
// The collection and the picker documents carry a `source` object whose
// display_id.adapter_luid is a 64-bit integer. QJsonValue stores every number as
// a double, so parsing and re-serialising would round a LUID above 2^53. These
// helpers keep the raw `source` text instead; the editor sends it back verbatim
// and QML never sees the number.

int rawSkipWs(const QString &s, int i)
{
    while (i < s.size() && s.at(i).isSpace())
        ++i;
    return i;
}

int rawSkipString(const QString &s, int i)
{
    if (i >= s.size() || s.at(i) != QLatin1Char('"'))
        return -1;
    ++i;
    while (i < s.size()) {
        const QChar c = s.at(i);
        if (c == QLatin1Char('\\')) {
            i += 2;
            continue;
        }
        if (c == QLatin1Char('"'))
            return i + 1;
        ++i;
    }
    return -1;
}

int rawSkipValue(const QString &s, int i, int depth = 0)
{
    i = rawSkipWs(s, i);
    if (i < 0 || i >= s.size() || depth > 512)
        return -1;
    const QChar c = s.at(i);
    if (c == QLatin1Char('"'))
        return rawSkipString(s, i);
    if (c == QLatin1Char('{') || c == QLatin1Char('[')) {
        const QChar close = c == QLatin1Char('{') ? QLatin1Char('}') : QLatin1Char(']');
        ++i;
        for (;;) {
            i = rawSkipWs(s, i);
            if (i < 0 || i >= s.size())
                return -1;
            if (s.at(i) == close)
                return i + 1;
            if (c == QLatin1Char('{')) {
                const int keyEnd = rawSkipString(s, i);
                if (keyEnd < 0)
                    return -1;
                i = rawSkipWs(s, keyEnd);
                if (i >= s.size() || s.at(i) != QLatin1Char(':'))
                    return -1;
                i = rawSkipValue(s, i + 1, depth + 1);
            } else {
                i = rawSkipValue(s, i, depth + 1);
            }
            if (i < 0)
                return -1;
            i = rawSkipWs(s, i);
            if (i < s.size() && s.at(i) == QLatin1Char(','))
                ++i;
        }
    }
    const int start = i;
    while (i < s.size() && !s.at(i).isSpace() && s.at(i) != QLatin1Char(',')
           && s.at(i) != QLatin1Char('}') && s.at(i) != QLatin1Char(']'))
        ++i;
    return i > start ? i : -1;
}

QString rawUnquote(const QString &s, int start, int end)
{
    const QJsonDocument doc =
        QJsonDocument::fromJson(("[" + s.mid(start, end - start) + "]").toUtf8());
    return doc.isArray() ? doc.array().at(0).toString() : QString();
}

QString jsonText(const QJsonValue &value)
{
    QJsonArray wrapper;
    wrapper.append(value);
    const QByteArray bytes = QJsonDocument(wrapper).toJson(QJsonDocument::Compact);
    return QString::fromUtf8(bytes.mid(1, bytes.size() - 2));
}

QString jsonStringLiteral(const QString &value)
{
    QJsonArray wrapper;
    wrapper.append(value);
    const QByteArray bytes = QJsonDocument(wrapper).toJson(QJsonDocument::Compact);
    return QString::fromUtf8(bytes.mid(1, bytes.size() - 2));
}

struct RawField {
    QString key;
    int keyStart = 0;
    int keyEnd = 0;
    int valueStart = 0;
    int valueEnd = 0;
};

bool rawObjectFields(const QString &s, int openBrace, QVector<RawField> *out)
{
    if (openBrace < 0 || openBrace >= s.size() || s.at(openBrace) != QLatin1Char('{'))
        return false;
    int i = rawSkipWs(s, openBrace + 1);
    while (i >= 0 && i < s.size() && s.at(i) != QLatin1Char('}')) {
        const int keyStart = i;
        const int keyEnd = rawSkipString(s, i);
        if (keyEnd < 0)
            return false;
        RawField field;
        field.key = rawUnquote(s, keyStart, keyEnd);
        field.keyStart = keyStart;
        field.keyEnd = keyEnd;
        i = rawSkipWs(s, keyEnd);
        if (i >= s.size() || s.at(i) != QLatin1Char(':'))
            return false;
        field.valueStart = rawSkipWs(s, i + 1);
        field.valueEnd = rawSkipValue(s, field.valueStart);
        if (field.valueEnd < 0)
            return false;
        out->append(field);
        i = rawSkipWs(s, field.valueEnd);
        if (i < s.size() && s.at(i) == QLatin1Char(','))
            i = rawSkipWs(s, i + 1);
    }
    return i >= 0 && i < s.size();
}

bool rawArrayElements(const QString &s, int openBracket, QVector<QPair<int, int>> *out)
{
    if (openBracket < 0 || openBracket >= s.size()
        || s.at(openBracket) != QLatin1Char('['))
        return false;
    int i = rawSkipWs(s, openBracket + 1);
    while (i >= 0 && i < s.size() && s.at(i) != QLatin1Char(']')) {
        const int start = i;
        const int end = rawSkipValue(s, i);
        if (end < 0)
            return false;
        out->append({start, end});
        i = rawSkipWs(s, end);
        if (i < s.size() && s.at(i) == QLatin1Char(','))
            i = rawSkipWs(s, i + 1);
    }
    return i >= 0 && i < s.size();
}

// The whole `source` object of the first object that has `key`.
QString rawObjectMember(const QString &s, int openBrace, const QString &key, bool *found = nullptr)
{
    QVector<RawField> fields;
    if (!rawObjectFields(s, openBrace, &fields))
        return {};
    for (const RawField &field : fields) {
        if (field.key == key) {
            if (found != nullptr)
                *found = true;
            return s.mid(field.valueStart, field.valueEnd - field.valueStart);
        }
    }
    if (found != nullptr)
        *found = false;
    return {};
}

// One item id and the raw text of its `source`, in the active scene.
QVector<QPair<qulonglong, QString>> rawCollectionSources(const QString &json, int sceneIndex,
                                                        QString *error)
{
    QVector<QPair<qulonglong, QString>> out;
    int root = rawSkipWs(json, 0);
    if (root < 0 || root >= json.size() || json.at(root) != QLatin1Char('{')) {
        if (error != nullptr)
            *error = QStringLiteral("collection is not a JSON object");
        return out;
    }
    const QString scenesText = rawObjectMember(json, root, QStringLiteral("scenes"));
    if (scenesText.isEmpty()) {
        if (error != nullptr)
            *error = QStringLiteral("collection has no scenes array");
        return out;
    }
    // Locate the scenes array in the original text: rawObjectMember returns a span but not its
    // offset, so re-scan the root fields for it.
    QVector<RawField> rootFields;
    rawObjectFields(json, root, &rootFields);
    int scenesStart = -1;
    for (const RawField &field : rootFields) {
        if (field.key == QLatin1String("scenes"))
            scenesStart = field.valueStart;
    }
    QVector<QPair<int, int>> scenes;
    if (scenesStart < 0 || !rawArrayElements(json, scenesStart, &scenes) || sceneIndex < 0
        || sceneIndex >= scenes.size()) {
        if (error != nullptr)
            *error = QStringLiteral("active scene is out of range");
        return out;
    }
    QVector<RawField> sceneFields;
    if (!rawObjectFields(json, scenes.at(sceneIndex).first, &sceneFields))
        return out;
    int itemsStart = -1;
    for (const RawField &field : sceneFields) {
        if (field.key == QLatin1String("items"))
            itemsStart = field.valueStart;
    }
    QVector<QPair<int, int>> items;
    if (itemsStart < 0 || !rawArrayElements(json, itemsStart, &items)) {
        if (error != nullptr)
            *error = QStringLiteral("scene has no items array");
        return out;
    }
    for (const auto &item : items) {
        QVector<RawField> itemFields;
        if (!rawObjectFields(json, item.first, &itemFields))
            continue;
        qulonglong id = 0;
        QString sourceText;
        for (const RawField &field : itemFields) {
            if (field.key == QLatin1String("id"))
                id = json.mid(field.valueStart, field.valueEnd - field.valueStart)
                         .toULongLong();
            else if (field.key == QLatin1String("source"))
                sourceText = json.mid(field.valueStart, field.valueEnd - field.valueStart);
        }
        out.append({id, sourceText});
    }
    return out;
}

// A list document (`{"monitors":[...]}`) with each entry's raw `source` text.
QVariantList listWithSourceText(const QString &json, const QString &key, QString *error)
{
    QVariantList out;
    int root = rawSkipWs(json, 0);
    if (root < 0 || root >= json.size() || json.at(root) != QLatin1Char('{')) {
        if (error != nullptr)
            *error = QStringLiteral("list is not a JSON object");
        return out;
    }
    QVector<RawField> rootFields;
    if (!rawObjectFields(json, root, &rootFields)) {
        if (error != nullptr)
            *error = QStringLiteral("list is not valid JSON");
        return out;
    }
    int arrayStart = -1;
    for (const RawField &field : rootFields) {
        if (field.key == key)
            arrayStart = field.valueStart;
    }
    QVector<QPair<int, int>> elements;
    if (arrayStart < 0 || !rawArrayElements(json, arrayStart, &elements)) {
        if (error != nullptr)
            *error = QStringLiteral("list has no %1 array").arg(key);
        return out;
    }
    for (const auto &element : elements) {
        QVariantMap entry =
            QJsonDocument::fromJson(json.mid(element.first, element.second - element.first)
                                        .toUtf8())
                .object()
                .toVariantMap();
        entry.insert(QStringLiteral("sourceText"),
                     rawObjectMember(json, element.first, QStringLiteral("source")));
        out.append(entry);
    }
    return out;
}

} // namespace

EngineBridge::EngineBridge(QObject *parent)
    : QObject(parent)
{
    m_appClock.start();

    m_statsTimer.setInterval(1000);
    connect(&m_statsTimer, &QTimer::timeout, this, &EngineBridge::refreshStatus);

    // The event timer is intentionally cheap: poll at most a bounded batch of
    // events per tick so a queue burst cannot monopolise the GUI thread.
    m_pollTimer.setInterval(kPollIntervalMs);
    connect(&m_pollTimer, &QTimer::timeout, this, &EngineBridge::pollEvents);

    m_settingsRetry.setSingleShot(true);
    m_settingsRetry.setInterval(150);
    connect(&m_settingsRetry, &QTimer::timeout, this, &EngineBridge::beginSettingsApply);

    m_collectionRetry.setSingleShot(true);
    m_collectionRetry.setInterval(150);
    connect(&m_collectionRetry, &QTimer::timeout, this, &EngineBridge::applyDefaultCollection);

    m_collectionSetRetry.setSingleShot(true);
    m_collectionSetRetry.setInterval(150);
    connect(&m_collectionSetRetry, &QTimer::timeout, this,
            &EngineBridge::applyPendingCollectionSet);

    m_collectionRefreshTimer.setSingleShot(true);
    m_collectionRefreshTimer.setInterval(150);
    connect(&m_collectionRefreshTimer, &QTimer::timeout, this, &EngineBridge::refreshCollection);

    m_mutationTimer.setSingleShot(true);
    m_mutationTimer.setInterval(120);
    connect(&m_mutationTimer, &QTimer::timeout, this, &EngineBridge::processMutations);

    // One shot after a settings write: the source worker applies a patch within its 250 ms
    // tick, so a tree read before then would show the old value. Never periodic.
    m_obsWriteRefreshTimer.setSingleShot(true);
    m_obsWriteRefreshTimer.setInterval(320);
    connect(&m_obsWriteRefreshTimer, &QTimer::timeout, this, [this]() {
        const QSet<qulonglong> ids = m_obsWriteRefresh;
        m_obsWriteRefresh.clear();
        for (qulonglong id : ids)
            requestObsProperties(id);
    });

    // Window exposure (docs/wip/perf/AUDIT-PREVIEW.md C5). Deliberately not started here: the poll
    // exists only while an owner has asked for a ring (updateExposurePollLocked), and the event
    // filter below handles the Qt transitions in between. 2 Hz is the bound the audit asked for;
    // the 1 Hz evidence line is emitted from the same tick and only while a ring is requested.
    m_exposureTimer.setInterval(500);
    connect(&m_exposureTimer, &QTimer::timeout, this, [this] {
        updateExposureState("poll", true);
        if (!anyRingRequested())
            return;
        const qint64 now = m_appClock.isValid() ? m_appClock.elapsed() : 0;
        if (now - m_occlusionLogMs >= 1000) {
            m_occlusionLogMs = now;
            logOcclusion(m_previewExposed ? "request" : "withdraw");
        }
    });

    // The shell's own store opens before the engine probe, so the first
    // settings apply already has the user's documents.
    m_profileStore = new ProfileStore(this);
    connect(m_profileStore, &ProfileStore::warningRaised, this,
            [this](const QString &text) {
                // Queued: a startup warning is raised while the QML engine is
                // still loading, so emit it after Main.qml has connected (the
                // toast slot would otherwise miss the first one).
                QMetaObject::invokeMethod(
                    this,
                    [this, text]() {
                        appendEventLog(QStringLiteral("persistence"), text, true);
                    },
                    Qt::QueuedConnection);
            });
    m_profileStore->open();
    qInfo().noquote() << "[profile] settings path:"
                      << QDir::toNativeSeparators(m_profileStore->settingsPath())
                      << "| collection:"
                      << QDir::toNativeSeparators(m_profileStore->collectionPath());

    probe();
}

QString EngineBridge::collectionName() const
{
    return m_profileStore != nullptr ? m_profileStore->activeCollectionName() : QString();
}

QString EngineBridge::profileName() const
{
    return m_profileStore != nullptr ? m_profileStore->activeProfileName() : QString();
}

EngineBridge::~EngineBridge()
{
    // Destroy the engine before the library is released: the DLL must never be
    // unloaded while render/audio/Link threads may still be alive.
    reset();
}

void EngineBridge::noteWindowShown()
{
    m_windowShownClock.start();
    m_windowShown = true;
    m_windowShownAtMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
    // The root QML window exists by the time main.cpp calls this. Adopt it as the shell's exposure
    // source now, so the very first ring request is already gated by the right window.
    adoptMainWindow();
    qInfo().noquote() << "[startup] window shown at" << m_windowShownAtMs
                      << "ms from app start";
}

void EngineBridge::adoptMainWindow()
{
    if (m_mainWindow != nullptr)
        return;
    // main.cpp cannot hand us the pointer (no new hook there), and this call happens immediately
    // after the QML root loads: the focused top-level window is the main window. Fall back to the
    // largest visible top-level QQuickWindow, which is the root in every normal launch (floating
    // docks are smaller and are created later).
    QWindow *candidate = QGuiApplication::focusWindow();
    if (candidate == nullptr || qobject_cast<QQuickWindow *>(candidate) == nullptr
        || !candidate->isVisible()) {
        qint64 bestArea = -1;
        for (QWindow *window : QGuiApplication::topLevelWindows()) {
            if (window == nullptr || !window->isVisible()
                || qobject_cast<QQuickWindow *>(window) == nullptr)
                continue;
            const qint64 area = qint64(window->width()) * qint64(window->height());
            if (area > bestArea) {
                bestArea = area;
                candidate = window;
            }
        }
    }
    if (candidate == nullptr) {
        qInfo().noquote() << "[occlusion] no top-level QQuickWindow at window-shown;"
                             " exposure gating stays inactive";
        return;
    }
    m_mainWindow = candidate;
    m_mainWindowEverExposed = candidate->isExposed();
    candidate->installEventFilter(this);
    qInfo().noquote() << "[occlusion] main window adopted |" << candidate->title()
                      << QStringLiteral("%1x%2").arg(candidate->width()).arg(candidate->height())
                      << "| exposed" << (candidate->isExposed() ? 1 : 0)
                      << "| visibility" << int(candidate->visibility());
    updateExposureState("adopt", false);
}

void EngineBridge::noteFirstFrame(qint64 elapsedMs)
{
    m_firstFrameMs = elapsedMs;
    const qint64 sinceShow = m_windowShown ? m_windowShownClock.elapsed() : -1;
    const qint64 appMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
    qInfo().noquote() << "[startup] first frame after" << elapsedMs
                      << "ms from window show |" << appMs << "ms from app start"
                      << "(bridge clock:" << sinceShow << "ms)";
}

// ---- window exposure (docs/wip/perf/AUDIT-PREVIEW.md C5) --------------------------------

bool EngineBridge::eventFilter(QObject *watched, QEvent *event)
{
    if (m_mainWindow != nullptr && watched == m_mainWindow) {
        switch (event->type()) {
        case QEvent::Expose:
        case QEvent::Show:
        case QEvent::Hide:
        case QEvent::WindowStateChange:
            // The Qt state is authoritative on the event path; DWM's cloaked flag has no event and
            // is folded in by the 2 Hz poll while a ring is requested.
            updateExposureState("event", false);
            break;
        default:
            break;
        }
    }
    return QObject::eventFilter(watched, event);
}

QString EngineBridge::programRingOwnerNames()
{
    QMutexLocker lock(&m_engineMutex);
    QStringList names;
    if (m_programRingOwners & (1u << unsigned(PreviewPaneRing)))
        names << QStringLiteral("preview");
    if (m_programRingOwners & (1u << unsigned(MultiviewRing)))
        names << QStringLiteral("multiview");
    if (m_programRingOwners & (1u << unsigned(ProjectorRing)))
        names << QStringLiteral("projector");
    return names.join(QLatin1Char(','));
}

bool EngineBridge::anyRingRequested()
{
    QMutexLocker lock(&m_engineMutex);
    return m_programRingOwners != 0 || m_filterPreviewOwners != 0;
}

void EngineBridge::updateExposurePollLocked()
{
    // GUI thread only: every caller is a GUI-thread enable/disable path (the render-thread surface
    // is acquire/release, which never moves an owner bit). The timer is the *only* new wakeup and
    // it exists only while a main-window consumer has asked for a ring: a projector-only request
    // is independent of the shell's exposure and does not need the DWM query.
    const unsigned mainWindowOwners = (1u << unsigned(PreviewPaneRing))
                                      | (1u << unsigned(MultiviewRing));
    const bool any = (m_programRingOwners & mainWindowOwners) != 0
                     || m_filterPreviewOwners != 0;
    if (any && !m_exposureTimer.isActive()) {
        m_exposureTimer.start();
    } else if (!any && m_exposureTimer.isActive()) {
        m_exposureTimer.stop();
        m_occlusionLogMs = 0;
    }
}

void EngineBridge::updateExposureState(const char *why, bool pollDwm)
{
    bool exposed = true;
    bool cloaked = false;
    QWindow *window = m_mainWindow.data();
    if (window != nullptr) {
        const bool visible = window->isVisible()
                             && window->visibility() != QWindow::Hidden
                             && window->visibility() != QWindow::Minimized;
        exposed = visible && window->isExposed();
        if (exposed) {
            m_mainWindowEverExposed = true;
        } else if (!m_mainWindowEverExposed) {
            // The window was adopted (and a ring requested) before its first expose. Withdrawing on
            // "not exposed yet" would stop the preview at every launch until the first paint, so
            // the pre-expose state is treated as visible; after the first real expose the platform
            // state is followed.
            exposed = true;
        }
        if (!visible) {
            cloaked = false;
        } else if (!pollDwm) {
            // A Qt expose is the platform saying the window is drawable now. DWM is only queried on
            // the poll: a cloaked window can stop being exposed without a Qt event, which is
            // exactly what the 2 Hz query is for.
            cloaked = false;
        } else {
            bool known = false;
            const bool nowCloaked = dwmCloaked(window, &known);
            cloaked = known ? nowCloaked : m_previewCloaked;
        }
    }

    const bool next = exposed && !cloaked;
    if (next == m_previewExposed && cloaked == m_previewCloaked)
        return;
    const bool wasExposed = m_previewExposed;
    m_previewExposed = next;
    m_previewCloaked = cloaked;
    if (wasExposed == next)
        return;

    if (!next) {
        // The A/B target's owner bit is ours, so move it here. The program-ring owners move in
        // their own files on the signal below; log before the emit so the line names the owners
        // that are being withdrawn.
        withdrawFilterPreviewForOcclusion();
        if (anyRingRequested())
            logOcclusion("withdraw");
        emit previewExposureChanged(false);
    } else {
        restoreFilterPreviewForExposure();
        // Direct connections: the pane and the grid re-request synchronously in their slots (the
        // same call they make when the dock is shown), so the line after the emit names the rings
        // that came back.
        emit previewExposureChanged(true);
        if (anyRingRequested())
            logOcclusion("request");
    }

    if (occlusionLogEnabled()) {
        qInfo().noquote() << "[occlusion] window" << (next ? "exposed" : "not exposed")
                          << "(" << why << ")"
                          << "| visibility" << (window ? int(window->visibility()) : -1)
                          << "| cloaked" << (cloaked ? 1 : 0);
    }
}

void EngineBridge::logOcclusion(const char *action)
{
    if (!occlusionLogEnabled())
        return;
    QString rings = programRingOwnerNames();
    if (rings.isEmpty())
        rings = QStringLiteral("none");
    bool filterOn = false;
    bool ringOn = false;
    {
        QMutexLocker lock(&m_engineMutex);
        filterOn = m_filterPreviewOwners != 0;
        ringOn = m_programRingShape.valid;
    }
    qInfo().noquote() << QStringLiteral("[occlusion] exposed=%1 cloaked=%2 rings=%3 filter=%4 "
                                        "ring=%5 action=%6")
                             .arg(m_previewExposed ? 1 : 0)
                             .arg(m_previewCloaked ? 1 : 0)
                             .arg(rings)
                             .arg(filterOn ? QStringLiteral("on") : QStringLiteral("off"))
                             .arg(ringOn ? QStringLiteral("on") : QStringLiteral("off"))
                             .arg(QString::fromLatin1(action));
}

QString EngineBridge::occlusionReport()
{
    const QString rings = programRingOwnerNames();
    bool filterOn = false;
    bool ringOn = false;
    {
        QMutexLocker lock(&m_engineMutex);
        filterOn = m_filterPreviewOwners != 0;
        ringOn = m_programRingShape.valid;
    }
    return QStringLiteral("exposed=%1 cloaked=%2 window=%3 visibility=%4 rings=%5 filter=%6 "
                          "ring=%7 poll_ms=500")
        .arg(m_previewExposed ? 1 : 0)
        .arg(m_previewCloaked ? 1 : 0)
        .arg(m_mainWindow != nullptr ? m_mainWindow->title() : QStringLiteral("<none>"))
        .arg(m_mainWindow != nullptr ? int(m_mainWindow->visibility()) : -1)
        .arg(rings.isEmpty() ? QStringLiteral("none") : rings)
        .arg(filterOn ? QStringLiteral("on") : QStringLiteral("off"))
        .arg(ringOn ? QStringLiteral("on") : QStringLiteral("off"));
}


void EngineBridge::reset()
{
    m_statsTimer.stop();
    m_pollTimer.stop();
    m_settingsRetry.stop();
    m_collectionRetry.stop();
    m_collectionSetRetry.stop();
    m_collectionRefreshTimer.stop();
    m_mutationTimer.stop();
    m_obsWriteRefreshTimer.stop();
    m_exposureTimer.stop();
    m_occlusionLogMs = 0;

    if (m_engine != nullptr) {
        // Detach the handle under the mutex first, then join OUTSIDE it. Holding m_engineMutex
        // across m_destroy deadlocks: the render thread releases a preview lease from
        // releaseResources/afterFrameEnd and that call takes the same mutex. Nulling under the
        // lock is what blocks new render calls (they see no handle); the join itself must not
        // hold a lock the render thread needs.
        auto *engineHandle = m_engine;
        {
            QMutexLocker lock(&m_engineMutex);
            engineHandle = m_engine;
            m_engine = nullptr;
            ++m_engineEpoch;
            // A new handle starts with no ring. The consumers re-request on the epoch change; a
            // stale owner bit here would tell them the ring was already on.
            m_programRingOwners = 0;
            for (unsigned index = 0; index < kProgramRingOwnerCount; ++index)
                m_programRingAsks[index] = 0;
            m_programRingLoggedConsumers = 0;
            // The A/B pane's owner bit is per handle too: a new engine has no preview ring, and a
            // stale bit would tell the pane the target was already on.
            m_filterPreviewOwners = 0;
            m_filterPreviewOccluded = false;
        }
        if (engineHandle != nullptr && m_destroy != nullptr) {
            QElapsedTimer joinClock;
            joinClock.start();
            qInfo().noquote() << "[engine] destroying handle" << engineHandle
                              << "(destroy joins any in-flight async start/apply)";
            // A device switch may be inside a blocking ABI call (up to 5 s). The handle cannot be
            // destroyed under it, so wait for that one call. Render acquire/release do not take
            // this mutex; they are excluded by the null handle above.
            QMutexLocker callLock(&m_engineCallMutex);
            m_destroy(engineHandle);
            qInfo().noquote() << "[engine] destroy/join returned in"
                              << joinClock.elapsed() << "ms";
        }
    }

    m_versionString = nullptr;
    m_abiVersion = nullptr;
    m_create = nullptr;
    m_startAsync = nullptr;
    m_destroy = nullptr;
    m_applySettings = nullptr;
    m_applySettingsAsync = nullptr;
    m_settingsJson = nullptr;
    m_setCollection = nullptr;
    m_collectionJson = nullptr;
    m_sceneCountFn = nullptr;
    m_statusJsonFn = nullptr;
    m_lastErrorFn = nullptr;
    m_rendererFn = nullptr;
    m_pollEvent = nullptr;
    m_stringFree = nullptr;
    m_threadLastError = nullptr;
    m_sceneAdd = nullptr;
    m_sceneRemove = nullptr;
    m_sceneRename = nullptr;
    m_sceneMove = nullptr;
    m_sceneSetCurrent = nullptr;
    m_sourceAdd = nullptr;
    m_sourceUpdate = nullptr;
    m_sourceRemove = nullptr;
    m_sourceMove = nullptr;
    m_sourceSetVisible = nullptr;
    m_sourceSetLocked = nullptr;
    m_sourceSetParent = nullptr;
    m_sourceInfoFn = nullptr;
    m_sourceKindsFn = nullptr;
    m_monitorsFn = nullptr;
    m_captureWindowsFn = nullptr;
    m_camerasFn = nullptr;
    m_obsTypesFn = nullptr;
    m_obsTypesRefreshFn = nullptr;
    m_obsPropertiesFn = nullptr;
    m_obsClickFn = nullptr;
    m_sourceRetryFn = nullptr;
    m_previewSupported = nullptr;
    m_previewEnable = nullptr;
    m_previewDisable = nullptr;
    m_previewAcquire = nullptr;
    m_previewRelease = nullptr;
    m_previewEnableTarget = nullptr;
    m_previewDisableTarget = nullptr;
    m_previewAcquireTarget = nullptr;
    m_previewSetConfig = nullptr;
    m_studioStateJson = nullptr;
    m_studioSetEnabled = nullptr;
    m_sceneSetPreview = nullptr;
    m_studioTrigger = nullptr;
    m_streamStart = nullptr;
    m_streamStop = nullptr;
    m_recordStart = nullptr;
    m_recordStop = nullptr;
    m_replayStart = nullptr;
    m_replayStop = nullptr;
    m_replaySave = nullptr;
    m_vcamStart = nullptr;
    m_vcamStop = nullptr;
    m_outputsJson = nullptr;
    m_linkQualityReset = nullptr;
    m_statsJson = nullptr;
    m_systemMonitor = nullptr;
    m_audioCount = nullptr;
    m_audioSnapshot = nullptr;
    m_audioSetVolume = nullptr;
    m_audioSetMuted = nullptr;
    m_audioSetTracks = nullptr;
    m_audioSetMonitor = nullptr;
    m_audioSetDelay = nullptr;
    m_audioStateJson = nullptr;
    m_audioDevicesJson = nullptr;
    m_audioSetDevice = nullptr;
    m_audioSetSolo = nullptr;
    m_audioSetMasterVolume = nullptr;
    m_audioSetMasterMute = nullptr;
    m_audioLoudness = nullptr;
    m_audioMasterLoudness = nullptr;
    m_audioLoudnessReset = nullptr;
    m_audioLoudnessClock = nullptr;
    m_engineLogPathFn = nullptr;
    m_engineLogPath.clear();
    m_engineLogPathRead = false;
    m_strips.clear();

    // PreventUnloadHint keeps the DLL mapped until process exit, so deleting
    // QLibrary never detaches a live engine or its callbacks.
    delete m_library;
    m_library = nullptr;

    m_status.clear();
    m_detail.clear();
    m_libraryPath.clear();
    m_abiVersionText.clear();
    m_engineVersion.clear();
    m_engineShortVersion.clear();
    m_renderer.clear();
    m_lastError.clear();
    m_statusJson.clear();
    m_settingsPath.clear();
    m_settingsApplyResult.clear();
    m_collectionApplyResult.clear();
    m_pendingSettingsDocument.clear();
    m_pendingCollectionSetDocument.clear();
    m_state.clear();
    m_sceneCount = 0;
    m_engineFps = 0.0;
    m_ready = false;
    m_asyncStart = false;
    m_settingsPending = false;
    m_settingsRetryCount = 0;
    m_collectionRetryCount = 0;
    m_collectionSetRetryCount = 0;
    m_collectionRefreshAttempts = 0;
    m_mutationAttempts = 0;
    m_pendingMutations.clear();
    m_scenes.clear();
    m_sources.clear();
    m_sourceRows.clear();
    m_lastGroupId = 0;
    m_activeScene = 0;
    m_activeSceneName.clear();
    m_collectionJsonText.clear();
    m_collectionStatus.clear();
    m_sourceKinds.clear();
    m_sourceKindGroups.clear();
    m_sourceCatalogStatus.clear();
    m_sourceCatalogInjected = false;
    m_monitors.clear();
    m_windows.clear();
    m_cameras.clear();
    m_audioInputs.clear();
    m_audioOutputs.clear();
    m_deviceListStates.clear();
    m_deviceListsPending.clear();
    m_deviceListsInjected = false;
    m_sourceStates.clear();
    m_unknownKindLogged.clear();
    m_obsHost.clear();
    m_obsTypes.clear();
    m_obsRequests.clear();
    m_obsSerial = 0;
    m_obsWriteRefresh.clear();
    m_obsInjected = false;
    m_obsTreeFixture.clear();
    m_obsClickFixture.clear();
    m_obsVerifyDelayMs = 0;
    m_eventLog.clear();
    m_lastEvent.clear();
    m_lastEventKind.clear();
    m_lastEventError = false;
    m_eventCount = 0;
    m_droppedEvents = 0;
    m_asyncStartMs = -1;
    m_asyncStartAtMs = -1;
    m_gpuAvailable = false;
    m_gpuEpoch = 0;
    m_gpuResets = 0;
    m_gpuRecovering = false;
    m_gpuCpuFallback = false;
    m_gpuReason.clear();
    m_gpuIngestAtMs = -1;
    m_gpuVerifyHold = false;
}

void EngineBridge::fail(const QString &status, const QString &detail)
{
    m_ready = false;
    m_status = status;
    m_detail = detail;
    qWarning().noquote() << "[engine]" << status << "\n" << detail;
    emit statusChanged();
    emit eventsChanged();
}

QString EngineBridge::threadError() const
{
    if (m_threadLastError == nullptr)
        return {};
    char buffer[1024] = {};
    m_threadLastError(buffer, sizeof(buffer));
    return QString::fromUtf8(buffer);
}

QString EngineBridge::engineError() const
{
    if (m_engine == nullptr || m_lastErrorFn == nullptr || m_stringFree == nullptr)
        return {};
    char *raw = nullptr;
    const qint32 result = m_lastErrorFn(m_engine, &raw);
    QString message;
    if (raw != nullptr) {
        message = QString::fromUtf8(raw);
        m_stringFree(raw);
    }
    if (result < 0)
        return {};
    return message;
}

void EngineBridge::probe()
{
    // Pending writes describe the engine that is about to be destroyed.
    if (m_profileStore != nullptr && !m_profileStore->readOnly()) {
        QString error;
        if (!m_profileStore->flush(&error) && !error.isEmpty())
            qWarning().noquote() << "[profile] flush before re-scan:" << error;
    }
    reset();
    emit statusChanged();

    QStringList candidates;
    QStringList attempts;

    const auto addCandidate = [&](const QString &raw, const QString &source) {
        if (raw.trimmed().isEmpty())
            return;

        QString path = raw.trimmed();
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QString::fromLatin1(kDllName));
        path = QDir::cleanPath(QFileInfo(path).absoluteFilePath());

        const QString note = source + QStringLiteral(": ") + native(path);
        if (!candidates.contains(path)) {
            candidates.append(path);
            attempts.append(note);
        } else {
            attempts.append(note + QStringLiteral(" (duplicate)"));
        }
    };

    // 1. Environment override. The task names FERRROUS_FFI_DLL; accept the
    //    correctly spelled FERROUS_FFI_DLL too, so both spellings work.
    addCandidate(qEnvironmentVariable("FERROUS_FFI_DLL"),
                 QStringLiteral("FERROUS_FFI_DLL"));
    addCandidate(qEnvironmentVariable("FERRROUS_FFI_DLL"),
                 QStringLiteral("FERRROUS_FFI_DLL"));

    // 2. Next to the executable (windeployqt / staging layout).
    const QString appDir = QCoreApplication::applicationDirPath();
    addCandidate(QDir(appDir).filePath(QString::fromLatin1(kDllName)),
                 QStringLiteral("exe dir"));

    // 3. Cargo release output, relative to ui-qt/build/ferrous_qt.exe.
    addCandidate(QDir(appDir).filePath(QStringLiteral("../../target/release/") +
                                       QString::fromLatin1(kDllName)),
                 QStringLiteral("target/release"));

    for (const QString &candidate : std::as_const(candidates)) {
        if (!QFileInfo::exists(candidate)) {
            attempts.append(QStringLiteral("missing: ") + native(candidate));
            continue;
        }

        auto *library = new QLibrary(candidate, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            attempts.append(QStringLiteral("load failed: ") + native(candidate) + QStringLiteral(" (") +
                            library->errorString() + QLatin1Char(')'));
            delete library;
            continue;
        }

        m_library = library;
        m_libraryPath = native(candidate);
        break;
    }

    if (m_library == nullptr) {
        QString detail = QStringLiteral("ferrous_ffi.dll was not found. Looked in:\n");
        detail += attempts.join(QLatin1Char('\n'));
        detail += QStringLiteral("\n\nBuild it with: cargo build --release -p ferrous-ffi\n"
                                 "The shell runs standalone until then.");
        m_state = QStringLiteral("absent");
        fail(QStringLiteral("engine: not built"), detail);
        return;
    }

    // Resolve every symbol explicitly. Required lifecycle/getter symbols are
    // hard ABI requirements; the async entry points and event poll are optional
    // so this shell still runs against a pre-async DLL.
    m_versionString = reinterpret_cast<VersionStringFn>(
        m_library->resolve("ferrous_version_string"));
    m_abiVersion = reinterpret_cast<AbiVersionFn>(
        m_library->resolve("ferrous_abi_version"));
    m_create = reinterpret_cast<CreateFn>(m_library->resolve("ferrous_engine_create"));
    m_startAsync = reinterpret_cast<StartAsyncFn>(
        m_library->resolve("ferrous_engine_start_async"));
    m_destroy = reinterpret_cast<DestroyFn>(m_library->resolve("ferrous_engine_destroy"));
    m_applySettings = reinterpret_cast<ApplySettingsFn>(
        m_library->resolve("ferrous_engine_apply_settings"));
    m_applySettingsAsync = reinterpret_cast<ApplySettingsAsyncFn>(
        m_library->resolve("ferrous_engine_apply_settings_async"));
    m_settingsJson = reinterpret_cast<SettingsJsonFn>(
        m_library->resolve("ferrous_engine_settings_json"));
    m_setCollection = reinterpret_cast<SetCollectionFn>(
        m_library->resolve("ferrous_engine_set_collection"));
    m_collectionJson = reinterpret_cast<CollectionJsonFn>(
        m_library->resolve("ferrous_engine_collection_json"));
    m_sceneCountFn = reinterpret_cast<SceneCountFn>(
        m_library->resolve("ferrous_engine_scene_count"));
    m_statusJsonFn = reinterpret_cast<StatusJsonFn>(
        m_library->resolve("ferrous_engine_status_json"));
    m_lastErrorFn = reinterpret_cast<LastErrorFn>(
        m_library->resolve("ferrous_engine_last_error"));
    m_rendererFn = reinterpret_cast<RendererFn>(m_library->resolve("ferrous_engine_renderer"));
    m_pollEvent = reinterpret_cast<PollEventFn>(
        m_library->resolve("ferrous_engine_poll_event"));
    m_stringFree = reinterpret_cast<StringFreeFn>(
        m_library->resolve("ferrous_string_free"));
    m_threadLastError = reinterpret_cast<ThreadLastErrorFn>(
        m_library->resolve("ferrous_last_error"));
    m_sceneAdd = reinterpret_cast<SceneAddFn>(m_library->resolve("ferrous_scene_add"));
    m_sceneRemove = reinterpret_cast<SceneRemoveFn>(m_library->resolve("ferrous_scene_remove"));
    m_sceneRename = reinterpret_cast<SceneRenameFn>(m_library->resolve("ferrous_scene_rename"));
    m_sceneMove = reinterpret_cast<SceneMoveFn>(m_library->resolve("ferrous_scene_move"));
    m_sceneSetCurrent = reinterpret_cast<SceneSetCurrentFn>(
        m_library->resolve("ferrous_scene_set_current"));
    m_sourceAdd = reinterpret_cast<SourceAddFn>(m_library->resolve("ferrous_source_add_json"));
    m_sourceUpdate = reinterpret_cast<SourceUpdateFn>(
        m_library->resolve("ferrous_source_update_json"));
    m_sourceRemove = reinterpret_cast<SourceRemoveFn>(
        m_library->resolve("ferrous_source_remove"));
    m_sourceMove = reinterpret_cast<SourceMoveFn>(m_library->resolve("ferrous_source_move"));
    m_sourceSetVisible = reinterpret_cast<SourceSetVisibleFn>(
        m_library->resolve("ferrous_source_set_visible"));
    m_sourceSetLocked = reinterpret_cast<SourceSetLockedFn>(
        m_library->resolve("ferrous_source_set_locked"));
    // Optional: a library built before scene groups does not export it, and the group actions
    // then report FERROUS_E_UNSUPPORTED instead of crashing.
    m_sourceSetParent = reinterpret_cast<SourceSetParentFn>(
        m_library->resolve("ferrous_source_set_parent"));
    m_sourceInfoFn = reinterpret_cast<SourceInfoFn>(m_library->resolve("ferrous_source_info"));
    m_sourceKindsFn = reinterpret_cast<SourceKindsJsonFn>(
        m_library->resolve("ferrous_source_kinds_json"));
    m_monitorsFn = reinterpret_cast<CaptureListJsonFn>(
        m_library->resolve("ferrous_capture_monitors_json"));
    m_captureWindowsFn = reinterpret_cast<CaptureListJsonFn>(
        m_library->resolve("ferrous_capture_windows_json"));
    m_camerasFn = reinterpret_cast<CaptureListJsonFn>(
        m_library->resolve("ferrous_capture_cameras_json"));
    // Optional: the OBS plugin source surface (docs/PLAN-OBS-PLUGIN-HOST.md). An older DLL
    // leaves these null and the shell says which call is missing instead of an empty list.
    m_obsTypesFn = reinterpret_cast<ObsTypesJsonFn>(
        m_library->resolve("ferrous_obs_source_types_json"));
    m_obsTypesRefreshFn = reinterpret_cast<ObsTypesRefreshFn>(
        m_library->resolve("ferrous_obs_source_types_refresh"));
    m_obsPropertiesFn = reinterpret_cast<ObsPropertiesJsonFn>(
        m_library->resolve("ferrous_obs_properties_json"));
    m_obsClickFn = reinterpret_cast<ObsClickPropertyFn>(
        m_library->resolve("ferrous_obs_click_property"));
    m_sourceRetryFn = reinterpret_cast<SourceRetryFn>(
        m_library->resolve("ferrous_source_retry"));
    m_previewSupported = reinterpret_cast<PreviewSharedSupportedFn>(
        m_library->resolve("ferrous_preview_shared_supported"));
    m_previewEnable = reinterpret_cast<PreviewSharedEnableFn>(
        m_library->resolve("ferrous_preview_shared_enable"));
    m_previewDisable = reinterpret_cast<PreviewSharedDisableFn>(
        m_library->resolve("ferrous_preview_shared_disable"));
    m_previewAcquire = reinterpret_cast<PreviewSharedAcquireFn>(
        m_library->resolve("ferrous_preview_shared_acquire"));
    m_previewRelease = reinterpret_cast<PreviewSharedReleaseFn>(
        m_library->resolve("ferrous_preview_shared_release"));
    // Optional: the target-named ring ("preview"/"vertical"). A DLL that predates
    // them keeps the program-only path and the Vertical dock stays schematic.
    m_previewEnableTarget = reinterpret_cast<PreviewSharedEnableTargetFn>(
        m_library->resolve("ferrous_preview_shared_enable_target"));
    m_previewDisableTarget = reinterpret_cast<PreviewSharedDisableTargetFn>(
        m_library->resolve("ferrous_preview_shared_disable_target"));
    m_previewAcquireTarget = reinterpret_cast<PreviewSharedAcquireTargetFn>(
        m_library->resolve("ferrous_preview_shared_acquire_target"));
    m_previewSetConfig = reinterpret_cast<PreviewSetConfigFn>(
        m_library->resolve("ferrous_preview_set_config"));
    // Studio mode state (optional, additive; see docs/wip/ui-parity/STUDIO-MODE.md).
    m_studioStateJson = reinterpret_cast<StudioStateJsonFn>(
        m_library->resolve("ferrous_studio_state_json"));
    m_studioSetEnabled = reinterpret_cast<StudioSetEnabledFn>(
        m_library->resolve("ferrous_studio_set_enabled"));
    m_sceneSetPreview = reinterpret_cast<SceneSetPreviewFn>(
        m_library->resolve("ferrous_scene_set_preview"));
    m_studioTrigger = reinterpret_cast<StudioTriggerFn>(
        m_library->resolve("ferrous_studio_trigger"));
    m_streamStart = reinterpret_cast<StreamStartFn>(
        m_library->resolve("ferrous_stream_start"));
    m_streamStop = reinterpret_cast<StreamStopFn>(
        m_library->resolve("ferrous_stream_stop"));
    m_recordStart = reinterpret_cast<RecordStartFn>(
        m_library->resolve("ferrous_record_start"));
    m_recordStop = reinterpret_cast<RecordStopFn>(
        m_library->resolve("ferrous_record_stop"));
    m_replayStart = reinterpret_cast<ReplayStartFn>(
        m_library->resolve("ferrous_replay_start"));
    m_replayStop = reinterpret_cast<ReplayStopFn>(
        m_library->resolve("ferrous_replay_stop"));
    m_replaySave = reinterpret_cast<ReplaySaveFn>(
        m_library->resolve("ferrous_replay_save"));
    m_vcamStart = reinterpret_cast<VcamStartFn>(
        m_library->resolve("ferrous_vcam_start"));
    m_vcamStop = reinterpret_cast<VcamStopFn>(
        m_library->resolve("ferrous_vcam_stop"));
    m_outputsJson = reinterpret_cast<OutputsJsonFn>(
        m_library->resolve("ferrous_outputs_get_json"));
    m_linkQualityReset = reinterpret_cast<LinkQualityResetFn>(
        m_library->resolve("ferrous_link_quality_reset"));
    m_statsJson = reinterpret_cast<StatsJsonFn>(
        m_library->resolve("ferrous_engine_stats_json"));
    m_systemMonitor = reinterpret_cast<SystemMonitorFn>(
        m_library->resolve("ferrous_engine_set_system_monitor"));
    m_setGpuTimestamps = reinterpret_cast<GpuTimestampsSetFn>(
        m_library->resolve("ferrous_engine_set_gpu_timestamps"));
    m_getGpuTimestamps = reinterpret_cast<GpuTimestampsGetFn>(
        m_library->resolve("ferrous_engine_gpu_timestamps"));
    m_audioCount = reinterpret_cast<AudioCountFn>(
        m_library->resolve("ferrous_audio_count"));
    m_audioSnapshot = reinterpret_cast<AudioSnapshotFn>(
        m_library->resolve("ferrous_audio_snapshot"));
    m_audioSetVolume = reinterpret_cast<AudioSetVolumeFn>(
        m_library->resolve("ferrous_audio_set_volume"));
    m_audioSetMuted = reinterpret_cast<AudioSetMutedFn>(
        m_library->resolve("ferrous_audio_set_muted"));
    m_audioSetTracks = reinterpret_cast<AudioSetTracksFn>(
        m_library->resolve("ferrous_audio_set_tracks"));
    m_audioSetMonitor = reinterpret_cast<AudioSetMonitorFn>(
        m_library->resolve("ferrous_audio_set_monitor"));
    m_audioSetDelay = reinterpret_cast<AudioSetDelayFn>(
        m_library->resolve("ferrous_audio_set_delay_ms"));
    m_audioStateJson = reinterpret_cast<AudioStateJsonFn>(
        m_library->resolve("ferrous_audio_state_json"));
    m_audioDevicesJson = reinterpret_cast<AudioDevicesJsonFn>(
        m_library->resolve("ferrous_audio_devices_json"));
    m_audioSetDevice = reinterpret_cast<AudioSetDeviceFn>(
        m_library->resolve("ferrous_audio_set_device"));
    m_audioSetSolo = reinterpret_cast<AudioSetSoloFn>(
        m_library->resolve("ferrous_audio_set_solo"));
    m_audioSetMasterVolume = reinterpret_cast<AudioSetMasterVolumeFn>(
        m_library->resolve("ferrous_audio_set_master_volume"));
    m_audioSetMasterMute = reinterpret_cast<AudioSetMasterMuteFn>(
        m_library->resolve("ferrous_audio_set_master_mute"));
    m_audioLoudness = reinterpret_cast<AudioLoudnessFn>(
        m_library->resolve("ferrous_audio_loudness"));
    m_audioMasterLoudness = reinterpret_cast<AudioMasterLoudnessFn>(
        m_library->resolve("ferrous_audio_master_loudness"));
    m_audioLoudnessReset = reinterpret_cast<AudioLoudnessResetFn>(
        m_library->resolve("ferrous_audio_loudness_reset"));
    m_audioLoudnessClock = reinterpret_cast<AudioLoudnessClockFn>(
        m_library->resolve("ferrous_audio_loudness_clock_ms"));
    m_engineLogPathFn = reinterpret_cast<EngineLogPathFn>(
        m_library->resolve("ferrous_engine_log_path"));

    struct Symbol {
        const char *name;
        bool resolved;
        bool required;
    };
    const Symbol symbols[] = {
        {"ferrous_abi_version", m_abiVersion != nullptr, true},
        {"ferrous_version_string", m_versionString != nullptr, true},
        {"ferrous_engine_create", m_create != nullptr, true},
        {"ferrous_engine_start_async", m_startAsync != nullptr, false},
        {"ferrous_engine_destroy", m_destroy != nullptr, true},
        {"ferrous_engine_apply_settings", m_applySettings != nullptr, true},
        {"ferrous_engine_apply_settings_async", m_applySettingsAsync != nullptr, false},
        {"ferrous_engine_settings_json", m_settingsJson != nullptr, true},
        {"ferrous_engine_set_collection", m_setCollection != nullptr, true},
        {"ferrous_engine_collection_json", m_collectionJson != nullptr, true},
        {"ferrous_engine_scene_count", m_sceneCountFn != nullptr, true},
        {"ferrous_engine_status_json", m_statusJsonFn != nullptr, true},
        {"ferrous_engine_last_error", m_lastErrorFn != nullptr, true},
        {"ferrous_engine_renderer", m_rendererFn != nullptr, true},
        {"ferrous_engine_poll_event", m_pollEvent != nullptr, false},
        {"ferrous_string_free", m_stringFree != nullptr, true},
        {"ferrous_last_error", m_threadLastError != nullptr, true},
        {"ferrous_scene_add", m_sceneAdd != nullptr, false},
        {"ferrous_scene_remove", m_sceneRemove != nullptr, false},
        {"ferrous_scene_rename", m_sceneRename != nullptr, false},
        {"ferrous_scene_move", m_sceneMove != nullptr, false},
        {"ferrous_scene_set_current", m_sceneSetCurrent != nullptr, false},
        {"ferrous_source_add_json", m_sourceAdd != nullptr, false},
        {"ferrous_source_update_json", m_sourceUpdate != nullptr, false},
        {"ferrous_source_remove", m_sourceRemove != nullptr, false},
        {"ferrous_source_move", m_sourceMove != nullptr, false},
        {"ferrous_source_set_visible", m_sourceSetVisible != nullptr, false},
        {"ferrous_source_set_locked", m_sourceSetLocked != nullptr, false},
        {"ferrous_source_set_parent", m_sourceSetParent != nullptr, false},
        {"ferrous_source_info", m_sourceInfoFn != nullptr, false},
        {"ferrous_source_kinds_json", m_sourceKindsFn != nullptr, false},
        {"ferrous_capture_monitors_json", m_monitorsFn != nullptr, false},
        {"ferrous_capture_windows_json", m_captureWindowsFn != nullptr, false},
        {"ferrous_capture_cameras_json", m_camerasFn != nullptr, false},
        {"ferrous_preview_shared_supported", m_previewSupported != nullptr, false},
        {"ferrous_preview_shared_enable", m_previewEnable != nullptr, false},
        {"ferrous_preview_shared_disable", m_previewDisable != nullptr, false},
        {"ferrous_preview_shared_acquire", m_previewAcquire != nullptr, false},
        {"ferrous_preview_shared_release", m_previewRelease != nullptr, false},
        {"ferrous_preview_shared_enable_target", m_previewEnableTarget != nullptr, false},
        {"ferrous_preview_shared_disable_target", m_previewDisableTarget != nullptr, false},
        {"ferrous_preview_shared_acquire_target", m_previewAcquireTarget != nullptr, false},
        {"ferrous_preview_set_config", m_previewSetConfig != nullptr, false},
        {"ferrous_stream_start", m_streamStart != nullptr, false},
        {"ferrous_stream_stop", m_streamStop != nullptr, false},
        {"ferrous_record_start", m_recordStart != nullptr, false},
        {"ferrous_record_stop", m_recordStop != nullptr, false},
        {"ferrous_replay_start", m_replayStart != nullptr, false},
        {"ferrous_replay_stop", m_replayStop != nullptr, false},
        {"ferrous_replay_save", m_replaySave != nullptr, false},
        {"ferrous_vcam_start", m_vcamStart != nullptr, false},
        {"ferrous_vcam_stop", m_vcamStop != nullptr, false},
        {"ferrous_outputs_get_json", m_outputsJson != nullptr, false},
        {"ferrous_link_quality_reset", m_linkQualityReset != nullptr, false},
        {"ferrous_engine_stats_json", m_statsJson != nullptr, false},
        {"ferrous_engine_set_system_monitor", m_systemMonitor != nullptr, false},
        {"ferrous_engine_set_gpu_timestamps", m_setGpuTimestamps != nullptr, false},
        {"ferrous_engine_gpu_timestamps", m_getGpuTimestamps != nullptr, false},
        {"ferrous_audio_count", m_audioCount != nullptr, false},
        {"ferrous_audio_snapshot", m_audioSnapshot != nullptr, false},
        {"ferrous_audio_set_volume", m_audioSetVolume != nullptr, false},
        {"ferrous_audio_set_muted", m_audioSetMuted != nullptr, false},
        {"ferrous_audio_set_tracks", m_audioSetTracks != nullptr, false},
        {"ferrous_audio_set_monitor", m_audioSetMonitor != nullptr, false},
        {"ferrous_audio_set_delay_ms", m_audioSetDelay != nullptr, false},
        {"ferrous_audio_state_json", m_audioStateJson != nullptr, false},
        {"ferrous_audio_devices_json", m_audioDevicesJson != nullptr, false},
        {"ferrous_audio_set_device", m_audioSetDevice != nullptr, false},
        {"ferrous_audio_set_solo", m_audioSetSolo != nullptr, false},
        {"ferrous_audio_set_master_volume", m_audioSetMasterVolume != nullptr, false},
        {"ferrous_audio_set_master_mute", m_audioSetMasterMute != nullptr, false},
        {"ferrous_audio_loudness", m_audioLoudness != nullptr, false},
        {"ferrous_audio_master_loudness", m_audioMasterLoudness != nullptr, false},
        {"ferrous_audio_loudness_reset", m_audioLoudnessReset != nullptr, false},
        {"ferrous_audio_loudness_clock_ms", m_audioLoudnessClock != nullptr, false},
        {"ferrous_engine_log_path", m_engineLogPathFn != nullptr, false},
    };

    QStringList symbolNotes;
    QStringList missing;
    for (const Symbol &symbol : symbols) {
        symbolNotes.append(QString::fromLatin1(symbol.name) + QStringLiteral(": ") +
                           (symbol.resolved ? QStringLiteral("resolved")
                                            : QStringLiteral("missing")));
        if (symbol.required && !symbol.resolved)
            missing.append(QString::fromLatin1(symbol.name));
    }

    if (m_abiVersion == nullptr) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nbut the FFI ABI entry point is missing.\n") +
                         symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI incomplete"), detail);
        return;
    }

    const quint32 version = m_abiVersion();
    if (version == 0) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nferrous_abi_version() returned 0.\n") +
                         symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI invalid"), detail);
        return;
    }

    m_abiVersionText = abiText(version);
    if (version != FERROUS_ABI_VERSION) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nABI 0x%1 (%2) does not match this shell's 0x%3 (%4).")
                             .arg(version, 8, 16, QLatin1Char('0'))
                             .arg(m_abiVersionText)
                             .arg(FERROUS_ABI_VERSION, 8, 16, QLatin1Char('0'))
                             .arg(abiText(FERROUS_ABI_VERSION));
        detail += QLatin1Char('\n') + symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI mismatch"), detail);
        return;
    }

    if (!missing.isEmpty()) {
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nABI %1 matches, but required symbols are missing:\n")
                             .arg(m_abiVersionText);
        detail += missing.join(QStringLiteral(", "));
        detail += QLatin1Char('\n') + symbolNotes.join(QLatin1Char('\n'));
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI incomplete"), detail);
        return;
    }

    m_engineVersion = m_versionString != nullptr
                          ? QString::fromUtf8(m_versionString()).trimmed()
                          : QStringLiteral("Ferrous engine (ABI %1)").arg(m_abiVersionText);
    if (m_profileStore != nullptr) {
        m_profileStore->setEngineVersion(m_engineVersion);
        m_profileStore->beginStartupApply();
    }
    m_startupSettingsApply = true;
    m_startupCollectionPending = false;

    qInfo().noquote() << "[engine] loaded" << m_libraryPath;
    qInfo().noquote() << "[engine] version:" << m_engineVersion
                      << "| ABI:" << m_abiVersionText;
    qInfo().noquote() << "[engine] async entry points:"
                      << (m_startAsync != nullptr ? "start_async" : "start(MISSING, sync fallback)")
                      << "|"
                      << (m_applySettingsAsync != nullptr ? "apply_settings_async"
                                                          : "apply_settings(MISSING, sync fallback)")
                      << "|"
                      << (m_pollEvent != nullptr ? "poll_event" : "poll_event(MISSING)");
    qInfo().noquote() << "[engine] shared preview entry points:"
                      << (previewSharedResolved() ? "supported/enable/disable/acquire/release"
                                                  : "MISSING (local producer fallback)");
    qInfo().noquote() << "[engine] CPU preview config entry point:"
                      << (m_previewSetConfig != nullptr
                              ? "ferrous_preview_set_config (off while the ring is the source)"
                              : "MISSING (the engine keeps composing its default CPU preview)");
    qInfo().noquote() << "[engine] stream output entry points:"
                      << (streamOutputAvailable() ? "start/stop" : "MISSING");
    qInfo().noquote() << "[engine] output entry points:"
                      << (outputFfiAvailable() ? "record/stream/replay/vcam + outputs_json"
                                               : "MISSING (Controls panel read-only)");
    qInfo().noquote() << "[engine] audio mixer entry points:"
                      << (audioFfiAvailable()
                              ? "snapshot/state/set_*/devices"
                              : "MISSING (Mixer panel unavailable)");
    qInfo().noquote() << "[engine] audio solo/master/device entry points:"
                      << (m_audioSetSolo != nullptr && m_audioSetMasterVolume != nullptr
                                  && m_audioSetDevice != nullptr
                              ? "set_solo/set_master_volume/set_device"
                              : "MISSING (solo/master/device controls disabled)");
    qInfo().noquote() << "[engine] audio loudness entry points:"
                      << (loudnessFfiAvailable()
                              ? "loudness/master_loudness/reset/clock_ms"
                              : "MISSING (loudness readouts disabled)");
    qInfo().noquote() << "[engine] engine log path entry point:"
                      << (m_engineLogPathFn != nullptr ? "ferrous_engine_log_path"
                                                       : "MISSING (diagnostics bundle has no log tail)");
    qInfo().noquote() << "[engine] stats entry points:"
                      << (statsFfiAvailable()
                              ? "stats_json + set_system_monitor"
                              : "MISSING (Stats/Performance panels read-only)");
    qInfo().noquote() << "[engine] gpu timestamp entry points:"
                      << (gpuTimestampFfiAvailable()
                              ? "set/get_gpu_timestamps"
                              : "MISSING (gpu_ms stays n/a)");

    m_state = QStringLiteral("loaded");
    m_statsTimer.start();
    startEngine();
}

bool EngineBridge::streamOutputAvailable() const
{
    return m_library != nullptr && m_streamStart != nullptr && m_streamStop != nullptr;
}

bool EngineBridge::startStreamWithCredentials(const QString &server, const QByteArray &key,
                                              QString *error)
{
    if (error != nullptr)
        error->clear();
    if (m_engine == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("engine not running");
        return false;
    }
    if (m_streamStart == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("ferrous_ffi does not export ferrous_stream_start");
        return false;
    }
    if (server.trimmed().isEmpty() || key.isEmpty()) {
        if (error != nullptr)
            *error = QStringLiteral("empty server URL or stream key");
        return false;
    }

    const QByteArray serverUtf8 = server.toUtf8();
    QByteArray escapedKey = escapedJson(key);
    // The live destinations are added explicitly so a Vertical (or any other)
    // destination starts with this session instead of relying on the engine's
    // saved-settings fallback. A caller-supplied key is never logged.
    QString settings = settingsJson();
    QByteArray destinations = destinationsFromSettings(settings, QJsonObject());
    settings.fill(QChar('\0'));
    settings.clear();
    QByteArray document;
    document.reserve(serverUtf8.size() + escapedKey.size() + destinations.size() + 64);
    document += "{\"main\":[\"";
    document += escapedJson(serverUtf8);
    document += "\",\"";
    document += escapedKey;
    document += "\"],\"destinations\":";
    document += destinations;
    document += '}';
    destinations.fill('\0');
    destinations.clear();
    escapedKey.fill('\0');
    escapedKey.clear();

    // ferrous_stream_start copies the session into the worker's job; our own
    // buffer is wiped right after the call and never logged.
    const qint32 code = m_streamStart(m_engine, document.constData());
    document.fill('\0');
    document.clear();

    if (code != FERROUS_OK) {
        QString detail = codeText(code);
        const QString last = engineError();
        if (!last.isEmpty())
            detail += QStringLiteral(" - ") + last;
        if (error != nullptr)
            *error = detail;
        qWarning().noquote() << "[engine] stream_start failed:" << detail;
        return false;
    }
    qInfo().noquote()
        << "[engine] stream_start queued with the TikTok session credentials (key not logged)";
    return true;
}

void EngineBridge::stopStream()
{
    if (m_engine == nullptr || m_streamStop == nullptr)
        return;
    m_streamStop(m_engine);
    qInfo() << "[engine] stream_stop requested";
}

bool EngineBridge::outputFfiAvailable() const
{
    return m_library != nullptr && m_recordStart != nullptr && m_recordStop != nullptr
           && m_streamStart != nullptr && m_streamStop != nullptr && m_replayStart != nullptr
           && m_replayStop != nullptr && m_replaySave != nullptr && m_vcamStart != nullptr
           && m_vcamStop != nullptr && m_outputsJson != nullptr;
}

QString EngineBridge::codeName(qint32 code)
{
    return codeText(code);
}

QString EngineBridge::ffiError() const
{
    const QString engine = engineError();
    if (!engine.isEmpty())
        return engine;
    const QString thread = threadError();
    return thread.isEmpty() ? QStringLiteral("no error") : thread;
}

qint32 EngineBridge::recordStart(QString *outPath)
{
    if (outPath != nullptr)
        outPath->clear();
    if (m_engine == nullptr || m_recordStart == nullptr)
        return FERROUS_E_NOT_RUNNING;
    char *raw = nullptr;
    const qint32 code = m_recordStart(m_engine, &raw);
    // The ABI documents *out_path = null on this slice: the engine picks the
    // path on its worker and reports it in OUTPUT_STARTED / outputs_get_json.
    if (raw != nullptr) {
        if (outPath != nullptr)
            *outPath = QString::fromUtf8(raw);
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    }
    qInfo().noquote() << "[outputs] record_start ->" << codeText(code);
    return code;
}

void EngineBridge::recordStop()
{
    if (m_engine == nullptr || m_recordStop == nullptr)
        return;
    m_recordStop(m_engine);
    qInfo() << "[outputs] record_stop requested";
}

qint32 EngineBridge::streamStartJson(const QString &sessionJson)
{
    if (m_engine == nullptr || m_streamStart == nullptr)
        return FERROUS_E_NOT_RUNNING;
    // Read the live settings here (GUI thread, before the FFI call) and add
    // every configured destination to the session document. The saved
    // document is read-only here: it is fetched, copied into the document and
    // dropped. The document itself is wiped after the call because a custom
    // session may carry a stream key.
    QString settings = settingsJson();
    QByteArray document = sessionWithDestinations(sessionJson, settings);
    settings.fill(QChar('\0'));
    settings.clear();
    const qint32 code = m_streamStart(m_engine, document.constData());
    // The FFI copies the document into its worker job. Never keep or log it:
    // a custom session may carry a stream key.
    document.fill('\0');
    document.clear();
    qInfo().noquote() << "[outputs] stream_start ->" << codeText(code)
                      << "(session document not retained)";
    return code;
}

qint32 EngineBridge::replayStart()
{
    if (m_engine == nullptr || m_replayStart == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const qint32 code = m_replayStart(m_engine);
    qInfo().noquote() << "[outputs] replay_start ->" << codeText(code);
    return code;
}

void EngineBridge::replayStop()
{
    if (m_engine == nullptr || m_replayStop == nullptr)
        return;
    m_replayStop(m_engine);
    qInfo() << "[outputs] replay_stop requested";
}

qint32 EngineBridge::replaySave(QString *outPath)
{
    if (outPath != nullptr)
        outPath->clear();
    if (m_engine == nullptr || m_replaySave == nullptr)
        return FERROUS_E_NOT_RUNNING;
    char *raw = nullptr;
    const qint32 code = m_replaySave(m_engine, &raw);
    if (raw != nullptr) {
        if (outPath != nullptr)
            *outPath = QString::fromUtf8(raw);
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    }
    qInfo().noquote() << "[outputs] replay_save ->" << codeText(code)
                      << (outPath != nullptr ? QDir::toNativeSeparators(*outPath) : QString());
    return code;
}

qint32 EngineBridge::vcamStart()
{
    if (m_engine == nullptr || m_vcamStart == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const qint32 code = m_vcamStart(m_engine);
    qInfo().noquote() << "[outputs] vcam_start ->" << codeText(code);
    return code;
}

void EngineBridge::vcamStop()
{
    if (m_engine == nullptr || m_vcamStop == nullptr)
        return;
    m_vcamStop(m_engine);
    qInfo() << "[outputs] vcam_stop requested";
}

qint32 EngineBridge::outputsJson(QString *json)
{
    if (json != nullptr)
        json->clear();
    if (m_engine == nullptr || m_outputsJson == nullptr || m_stringFree == nullptr)
        return FERROUS_E_NOT_RUNNING;
    char *raw = nullptr;
    const qint32 code = m_outputsJson(m_engine, &raw);
    if (code == FERROUS_OK && raw != nullptr && json != nullptr)
        *json = QString::fromUtf8(raw);
    if (raw != nullptr)
        m_stringFree(raw);
    return code;
}

qint32 EngineBridge::linkQualityReset(const QString &idOrName)
{
    if (m_engine == nullptr || m_linkQualityReset == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const QByteArray target = idOrName.toUtf8();
    const qint32 code = m_linkQualityReset(m_engine, target.constData());
    // One line per click: the id/name is not a secret (a scene item name), and
    // the code is the evidence that the export was actually called.
    qInfo().noquote() << "[link] quality_reset" << idOrName << "->" << codeText(code);
    return code;
}

bool EngineBridge::statsFfiAvailable() const
{
    return m_library != nullptr && m_statsJson != nullptr && m_systemMonitor != nullptr
           && m_stringFree != nullptr;
}

qint32 EngineBridge::statsJson(QString *json)
{
    if (json != nullptr)
        json->clear();
    if (m_engine == nullptr || m_statsJson == nullptr || m_stringFree == nullptr)
        return FERROUS_E_NOT_RUNNING;
    char *raw = nullptr;
    const qint32 code = m_statsJson(m_engine, &raw);
    if (code == FERROUS_OK && raw != nullptr && json != nullptr)
        *json = QString::fromUtf8(raw);
    if (raw != nullptr)
        m_stringFree(raw);
    return code;
}

qint32 EngineBridge::setSystemMonitor(bool active)
{
    if (m_engine == nullptr || m_systemMonitor == nullptr)
        return FERROUS_E_NOT_RUNNING;
    return m_systemMonitor(m_engine, active ? 1 : 0);
}

bool EngineBridge::ingestStatsJson(const QString &statsJson)
{
    if (m_gpuVerifyHold)
        return false;
    return applyStatsGpu(statsJson);
}

bool EngineBridge::injectStatsJsonForVerify(const QString &statsJson)
{
    return applyStatsGpu(statsJson);
}

void EngineBridge::setGpuStatsVerifyHold(bool hold)
{
    m_gpuVerifyHold = hold;
    qInfo().noquote() << "[gpu] verify hold" << (hold ? "on" : "off");
}

bool EngineBridge::applyStatsGpu(const QString &statsJson)
{
    const qint64 now = m_appClock.isValid() ? m_appClock.elapsed() : 0;
    m_gpuIngestAtMs = now;

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(statsJson.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject())
        return false;
    const QJsonObject root = document.object();

    const QJsonValue gpuValue = root.value(QStringLiteral("gpu"));
    if (!gpuValue.isObject()) {
        // An engine older than the field: no device-loss reporting at all. Stay
        // quiet (no banner) rather than treating "unknown" as "recovering".
        bool changed = m_gpuAvailable || m_gpuRecovering;
        m_gpuAvailable = false;
        m_gpuRecovering = false;
        if (changed) {
            qInfo().noquote() << "[gpu] stats document has no gpu object "
                                 "(older engine); recovery banner stays hidden";
            emit gpuChanged();
        }
        return false;
    }

    // While the engine is starting/applying/busy its stats call reports
    // EngineStatus::default() (epoch 1, not recovering) rather than a live
    // sample. Folding that would clear a real banner and look like a reset, so
    // only a running engine's group is authoritative. The last known state is
    // kept until the next running sample.
    const QString state = root.value(QStringLiteral("state")).toString();
    if (state != QLatin1String("running") && !root.value(QStringLiteral("ready")).toBool())
        return false;

    const QJsonObject gpu = gpuValue.toObject();
    const quint64 epoch =
        qMax<quint64>(1, quint64(gpu.value(QStringLiteral("epoch")).toInteger(1)));
    const int resets = int(gpu.value(QStringLiteral("resets")).toInteger(0));
    const bool recovering = gpu.value(QStringLiteral("recovering")).toBool(false);
    const bool cpuFallback = gpu.value(QStringLiteral("cpu_fallback")).toBool(false);
    const QString reason = gpu.value(QStringLiteral("reason")).toString();

    const bool changed = !m_gpuAvailable || m_gpuEpoch != epoch || m_gpuResets != resets
                         || m_gpuRecovering != recovering
                         || m_gpuCpuFallback != cpuFallback || m_gpuReason != reason;
    m_gpuAvailable = true;
    m_gpuEpoch = epoch;
    m_gpuResets = resets;
    m_gpuRecovering = recovering;
    m_gpuCpuFallback = cpuFallback;
    m_gpuReason = reason;

    if (changed) {
        qInfo().noquote()
            << QStringLiteral("[gpu] epoch=%1 resets=%2 recovering=%3 cpu_fallback=%4 reason=%5")
                   .arg(epoch)
                   .arg(resets)
                   .arg(recovering ? 1 : 0)
                   .arg(cpuFallback ? 1 : 0)
                   .arg(reason.isEmpty() ? QStringLiteral("-") : reason);
        emit gpuChanged();
    }
    return true;
}

void EngineBridge::pollGpuStats()
{
    if (m_engine == nullptr || !statsFfiAvailable())
        return;
    // StatsBridge's 250 ms sample already carries this document while a dock is
    // open (it calls ingestStatsJson). Only fetch one when that sample is older
    // than the 1 Hz status cadence this method runs on; no new timer, no
    // duplicate call.
    const qint64 now = m_appClock.isValid() ? m_appClock.elapsed() : 0;
    if (m_gpuIngestAtMs >= 0 && now - m_gpuIngestAtMs < 900)
        return;
    QString json;
    if (statsJson(&json) != FERROUS_OK || json.isEmpty())
        return;
    ingestStatsJson(json);
}

bool EngineBridge::gpuTimestampFfiAvailable() const
{
    return m_library != nullptr && m_setGpuTimestamps != nullptr && m_getGpuTimestamps != nullptr;
}

qint32 EngineBridge::setGpuTimestamps(bool active)
{
    if (m_engine == nullptr || m_setGpuTimestamps == nullptr)
        return FERROUS_E_NOT_RUNNING;
    return m_setGpuTimestamps(m_engine, active ? 1 : 0);
}

qint32 EngineBridge::gpuTimestamps()
{
    if (m_engine == nullptr || m_getGpuTimestamps == nullptr)
        return FERROUS_E_NOT_RUNNING;
    return m_getGpuTimestamps(m_engine);
}

bool EngineBridge::audioFfiAvailable() const
{
    return m_library != nullptr && m_audioCount != nullptr && m_audioSnapshot != nullptr
           && m_audioSetVolume != nullptr && m_audioSetMuted != nullptr
           && m_audioSetTracks != nullptr && m_audioSetMonitor != nullptr
           && m_audioSetDelay != nullptr && m_audioStateJson != nullptr
           && m_audioDevicesJson != nullptr;
}

qint32 EngineBridge::audioSnapshot(QVector<FerrousAudioStrip> *strips,
                                   FerrousAudioLevels *master)
{
    if (strips == nullptr)
        return FERROUS_E_INVALID;
    if (m_engine == nullptr || m_audioSnapshot == nullptr)
        return FERROUS_E_NOT_RUNNING;

    if (m_strips.size() < 16)
        m_strips.resize(16);
    for (int pass = 0; pass < 2; ++pass) {
        if (m_strips.size() > strips->size())
            strips->resize(m_strips.size());
        if (master != nullptr)
            master->struct_size = static_cast<quint32>(sizeof(FerrousAudioLevels));
        quint32 count = 0;
        const qint32 code = m_audioSnapshot(
            m_engine, m_strips.data(), static_cast<quint32>(sizeof(FerrousAudioStrip)),
            static_cast<quint32>(m_strips.size()), &count,
            master != nullptr ? master : nullptr);
        if (code != FERROUS_OK)
            return code;
        if (count <= static_cast<quint32>(m_strips.size())) {
            strips->resize(static_cast<int>(count));
            std::copy(m_strips.constBegin(), m_strips.constBegin() + count, strips->begin());
            return FERROUS_OK;
        }
        // More channels than the buffer: the first `capacity` meters were
        // consumed, so grow and re-poll for the rest (README audio mixer).
        m_strips.resize(static_cast<int>(count));
    }
    return FERROUS_E_BUSY;
}

qint32 EngineBridge::audioStateJson(QString *json)
{
    if (json != nullptr)
        json->clear();
    if (m_engine == nullptr || m_audioStateJson == nullptr || m_stringFree == nullptr)
        return FERROUS_E_NOT_RUNNING;
    char *raw = nullptr;
    const qint32 code = m_audioStateJson(m_engine, &raw);
    if (code == FERROUS_OK && raw != nullptr && json != nullptr)
        *json = QString::fromUtf8(raw);
    if (raw != nullptr)
        m_stringFree(raw);
    return code;
}

qint32 EngineBridge::audioSetVolume(const QString &id, float volume)
{
    if (m_engine == nullptr || m_audioSetVolume == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const QByteArray bytes = id.toUtf8();
    return m_audioSetVolume(m_engine, bytes.constData(), volume);
}

qint32 EngineBridge::audioSetMuted(const QString &id, bool muted)
{
    if (m_engine == nullptr || m_audioSetMuted == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const QByteArray bytes = id.toUtf8();
    return m_audioSetMuted(m_engine, bytes.constData(), muted ? 1 : 0);
}

qint32 EngineBridge::audioSetTracks(const QString &id, quint32 mask)
{
    if (m_engine == nullptr || m_audioSetTracks == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const QByteArray bytes = id.toUtf8();
    return m_audioSetTracks(m_engine, bytes.constData(), mask);
}

qint32 EngineBridge::audioSetMonitor(const QString &id, quint8 mode)
{
    if (m_engine == nullptr || m_audioSetMonitor == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const QByteArray bytes = id.toUtf8();
    return m_audioSetMonitor(m_engine, bytes.constData(), mode);
}

qint32 EngineBridge::audioSetDelayMs(const QString &id, quint32 delayMs)
{
    if (m_engine == nullptr || m_audioSetDelay == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const QByteArray bytes = id.toUtf8();
    return m_audioSetDelay(m_engine, bytes.constData(), delayMs);
}

qint32 EngineBridge::audioSetSolo(const QString &id, bool solo)
{
    if (m_engine == nullptr || m_audioSetSolo == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const QByteArray bytes = id.toUtf8();
    return m_audioSetSolo(m_engine, bytes.constData(), solo ? 1 : 0);
}

qint32 EngineBridge::audioSetMasterVolume(float volume)
{
    if (m_engine == nullptr || m_audioSetMasterVolume == nullptr)
        return FERROUS_E_NOT_RUNNING;
    return m_audioSetMasterVolume(m_engine, volume);
}

qint32 EngineBridge::audioSetMasterMute(bool muted)
{
    if (m_engine == nullptr || m_audioSetMasterMute == nullptr)
        return FERROUS_E_NOT_RUNNING;
    return m_audioSetMasterMute(m_engine, muted);
}

bool EngineBridge::loudnessFfiAvailable() const
{
    return m_audioLoudness != nullptr && m_audioMasterLoudness != nullptr
           && m_audioLoudnessReset != nullptr && m_audioLoudnessClock != nullptr;
}

qint32 EngineBridge::audioLoudness(quint32 track, FerrousAudioLoudness *out)
{
    if (out == nullptr)
        return FERROUS_E_INVALID;
    if (m_engine == nullptr || m_audioLoudness == nullptr)
        return FERROUS_E_NOT_RUNNING;
    out->struct_size = static_cast<quint32>(sizeof(FerrousAudioLoudness));
    return m_audioLoudness(m_engine, track, out);
}

qint32 EngineBridge::audioMasterLoudness(FerrousAudioLoudness *out)
{
    if (out == nullptr)
        return FERROUS_E_INVALID;
    if (m_engine == nullptr || m_audioMasterLoudness == nullptr)
        return FERROUS_E_NOT_RUNNING;
    out->struct_size = static_cast<quint32>(sizeof(FerrousAudioLoudness));
    return m_audioMasterLoudness(m_engine, out);
}

qint32 EngineBridge::audioLoudnessReset()
{
    if (m_engine == nullptr || m_audioLoudnessReset == nullptr)
        return FERROUS_E_NOT_RUNNING;
    return m_audioLoudnessReset(m_engine);
}

qint32 EngineBridge::audioLoudnessClockMs(quint64 *out)
{
    if (out == nullptr)
        return FERROUS_E_INVALID;
    *out = 0;
    if (m_engine == nullptr || m_audioLoudnessClock == nullptr)
        return FERROUS_E_NOT_RUNNING;
    return m_audioLoudnessClock(m_engine, out);
}

qint32 EngineBridge::audioSetDeviceBlocking(quint8 kind, const QString &id, QString *error)
{
    if (error != nullptr)
        error->clear();

    // No m_engineMutex here: that one is taken by the scene-graph render thread
    // for every preview frame and must not wait for a device open. reset() takes
    // the same m_engineCallMutex before destroying the handle.
    QMutexLocker callLock(&m_engineCallMutex);
    if (m_engine == nullptr || m_audioSetDevice == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("the audio device entry point is missing");
        return FERROUS_E_NOT_RUNNING;
    }
    const QByteArray bytes = id.toUtf8();
    const qint32 code = m_audioSetDevice(m_engine, kind, bytes.isEmpty() ? nullptr
                                                                       : bytes.constData());
    if (code != FERROUS_OK && error != nullptr) {
        // ferrous_last_error is per-thread; this worker reads its own slot.
        const QString message = threadError();
        *error = message.isEmpty() ? codeName(code) : message;
    }
    return code;
}

void EngineBridge::requestAudioDeviceSwitch(quint8 kind, const QString &id)
{
    if (m_audioSetDevice == nullptr) {
        QMetaObject::invokeMethod(
            this,
            [this, kind, id]() {
                emit audioDeviceSwitchFinished(kind, id, false, FERROUS_E_NOT_RUNNING,
                                               QStringLiteral("the audio device entry point "
                                                              "is missing"));
            },
            Qt::QueuedConnection);
        return;
    }

    const QPointer<EngineBridge> guard(this);

    struct SwitchTask final : public QRunnable {
        QPointer<EngineBridge> guard;
        quint8 kind = 0;
        QString id;
        void run() override
        {
            qint32 code = FERROUS_E_NOT_RUNNING;
            QString error;
            if (guard)
                code = guard->audioSetDeviceBlocking(kind, id, &error);
            if (error.isEmpty() && code != FERROUS_OK)
                error = EngineBridge::codeName(code);

            QCoreApplication *app = QCoreApplication::instance();
            if (app == nullptr)
                return;
            QMetaObject::invokeMethod(
                app,
                [guard = guard, kind = kind, id = id, code, error]() {
                    if (guard) {
                        emit guard->audioDeviceSwitchFinished(kind, id, code == FERROUS_OK, code,
                                                              error);
                    }
                },
                Qt::QueuedConnection);
        }
    };

    auto *task = new SwitchTask;
    task->guard = guard;
    task->kind = kind;
    task->id = id;
    qInfo().noquote() << "[audio] device switch on a worker thread:" << id;
    QThreadPool::globalInstance()->start(task);
}

QString EngineBridge::logPath()
{
    if (m_engineLogPathRead && !m_engineLogPath.isEmpty())
        return m_engineLogPath;
    if (m_engine == nullptr || m_engineLogPathFn == nullptr || m_stringFree == nullptr)
        return m_engineLogPath;
    char *raw = nullptr;
    const qint32 code = m_engineLogPathFn(m_engine, &raw);
    if (code == FERROUS_OK && raw != nullptr) {
        m_engineLogPath = QString::fromUtf8(raw).trimmed();
        m_engineLogPathRead = true;
        qInfo().noquote() << "[engine] log file:" << m_engineLogPath;
    }
    if (raw != nullptr)
        m_stringFree(raw);
    return m_engineLogPath;
}

void EngineBridge::requestAudioDevices()
{
    if (m_audioDevicesJson == nullptr || m_audioDevicesPending)
        return;
    m_audioDevicesPending = true;

    // The guard is built on the GUI thread; the task only posts through
    // QCoreApplication (which outlives the bridge), like the VST3 scan task.
    const QPointer<EngineBridge> guard(this);

    struct DevicesTask final : public QRunnable {
        QPointer<EngineBridge> guard;
        AudioDevicesJsonFn enumerate = nullptr;
        StringFreeFn freeString = nullptr;
        void run() override
        {
            char *raw = nullptr;
            const qint32 code = enumerate(&raw);
            QString json;
            if (raw != nullptr) {
                json = QString::fromUtf8(raw);
                freeString(raw);
            }
            QString error;
            if (code != FERROUS_OK)
                error = QStringLiteral("ferrous_audio_devices_json -> %1")
                            .arg(EngineBridge::codeName(code));
            QCoreApplication *app = QCoreApplication::instance();
            if (app == nullptr)
                return;
            QMetaObject::invokeMethod(
                app,
                [guard = guard, json, error]() {
                    if (guard)
                        guard->onAudioDevicesLoaded(json, error);
                },
                Qt::QueuedConnection);
        }
    };

    auto *task = new DevicesTask;
    task->guard = guard;
    task->enumerate = m_audioDevicesJson;
    task->freeString = m_stringFree;
    qInfo() << "[audio] enumerating devices on a worker thread";
    QThreadPool::globalInstance()->start(task);
}

void EngineBridge::onAudioDevicesLoaded(const QString &json, const QString &error)
{
    m_audioDevicesPending = false;
    if (!error.isEmpty()) {
        qWarning().noquote() << "[audio]" << error;
        m_deviceListStates.insert(QStringLiteral("audio"), QStringLiteral("error"));
        emit deviceListsChanged();
        emit audioDevicesLoaded(QString(), error);
        return;
    }
    qInfo().noquote() << "[audio] devices:" << json;
    const QJsonObject root = QJsonDocument::fromJson(json.toUtf8()).object();
    m_audioOutputs.clear();
    for (const QJsonValue &value : root.value(QStringLiteral("outputs")).toArray())
        m_audioOutputs.append(value.toString());
    m_audioInputs.clear();
    for (const QJsonValue &value : root.value(QStringLiteral("inputs")).toArray())
        m_audioInputs.append(value.toString());
    m_deviceListStates.insert(QStringLiteral("audio"), QStringLiteral("ready"));
    emit deviceListsChanged();
    emit audioDevicesLoaded(json, QString());
}

void EngineBridge::startEngine()
{
    // Prefer the non-blocking lifecycle when the DLL exports both the async
    // starter and the event poll that reports its completion.
    if (m_startAsync != nullptr && m_pollEvent != nullptr) {
        m_asyncStart = true;
        m_state = QStringLiteral("starting");
        m_ready = false;

        m_asyncStartAtMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
        QElapsedTimer startClock;
        startClock.start();
        FerrousEngine *handle = m_startAsync();
        m_asyncStartMs = startClock.elapsed();

        if (handle == nullptr) {
            m_state = QStringLiteral("failed");
            m_lastError = threadError();
            QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                             QStringLiteral("\nferrous_engine_start_async() returned null.");
            if (!m_lastError.isEmpty())
                detail += QStringLiteral("\nferrous_last_error: ") + m_lastError;
            fail(QStringLiteral("engine: create failed"), detail);
            return;
        }

        m_engine = handle;
        m_pollTimer.start();
        qInfo().noquote() << "[engine] start_async returned in" << m_asyncStartMs
                          << "ms; waiting for FERROUS_EV_ENGINE_STARTED (handle" << m_engine
                          << ")";
        updateStatus();
        emit statusChanged();
        return;
    }

    // Fallback for older DLLs. This blocks ~1 s on the GUI thread, exactly as
    // the first connected slice did; it is only reached when start_async or
    // poll_event is missing.
    m_asyncStart = false;
    m_state = QStringLiteral("starting");
    m_ready = false;
    qWarning() << "[engine] async lifecycle unavailable; falling back to blocking create";

    if (m_create == nullptr || m_destroy == nullptr) {
        m_state = QStringLiteral("failed");
        fail(QStringLiteral("engine: ABI incomplete"),
             QStringLiteral("create/destroy are not available."));
        return;
    }

    QElapsedTimer startClock;
    startClock.start();
    m_engine = m_create();
    qInfo() << "[engine] ferrous_engine_create() returned in" << startClock.elapsed() << "ms";
    if (m_engine == nullptr) {
        m_state = QStringLiteral("failed");
        m_lastError = threadError();
        QString detail = QStringLiteral("Loaded ") + m_libraryPath +
                         QStringLiteral("\nferrous_engine_create() returned null.");
        if (!m_lastError.isEmpty())
            detail += QStringLiteral("\nferrous_last_error: ") + m_lastError;
        fail(QStringLiteral("engine: create failed"), detail);
        return;
    }
    qInfo().noquote() << "[engine] handle created" << m_engine;

    // A synchronous create is already ready; the sync settings path follows.
    m_ready = true;
    m_state = QStringLiteral("running");
    if (m_pollEvent != nullptr)
        m_pollTimer.start();
    // Cheap and pure: the Add Source menu and the editor are generated from it.
    refreshSourceCatalog();

    const QString settingsDocument = prepareSettingsDocument();
    if (m_applySettings != nullptr) {
        const QByteArray utf8 = settingsDocument.toUtf8();
        const qint32 code = m_applySettings(m_engine, utf8.constData());
        m_settingsApplyResult = codeText(code) + QStringLiteral(" (sync fallback)");
        if (code == FERROUS_OK) {
            qInfo() << "[engine] apply_settings -> OK";
            if (m_profileStore != nullptr) {
                m_profileStore->rebaseSettings(settingsJson());
                m_profileStore->endStartupApply();
            }
            m_startupSettingsApply = false;
        } else {
            m_lastError = engineError();
            qWarning().noquote() << "[engine] apply_settings failed:" << codeText(code)
                                 << m_lastError;
            if (m_profileStore != nullptr)
                m_profileStore->endStartupApply();
            m_startupSettingsApply = false;
        }
    } else {
        m_settingsApplyResult = QStringLiteral("not resolved");
        if (m_profileStore != nullptr)
            m_profileStore->endStartupApply();
        m_startupSettingsApply = false;
    }

    // Sync create already blocked, so there is no flash to hide: settings
    // first, then the saved collection.
    applyStartupCollection();

    if (m_sceneCountFn != nullptr)
        m_sceneCount = static_cast<int>(m_sceneCountFn(m_engine));

    m_lastError = engineError();
    refreshStatus();
}

QString EngineBridge::prepareSettingsDocument(bool *needsRetry)
{
    if (needsRetry != nullptr)
        *needsRetry = false;

    // The shell's store is authoritative once it holds a document; the engine
    // is only read when there is nothing saved yet (first run, no profile).
    if (m_profileStore != nullptr && m_profileStore->hasSettingsDocument()) {
        const QString saved = m_profileStore->settingsDocument();
        if (!saved.trimmed().isEmpty()) {
            m_settingsPath = m_profileStore->settingsPath();
            qInfo().noquote() << "[engine] settings document from the profile store:"
                              << native(m_settingsPath) << saved.size() << "bytes";
            return saved;
        }
    }

    QString settingsDocument;
    if (m_settingsJson != nullptr && m_engine != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_settingsJson(m_engine, &raw);
        if (code == FERROUS_OK && raw != nullptr) {
            settingsDocument = QString::fromUtf8(raw);
        } else if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            // The engine is temporarily unavailable (async start/apply). Do not
            // substitute defaults: retry once the completion event clears it.
            if (needsRetry != nullptr)
                *needsRetry = true;
            if (raw != nullptr && m_stringFree != nullptr)
                m_stringFree(raw);
            qInfo().noquote() << "[engine] settings_json ->" << codeText(code)
                              << "; will retry";
            return {};
        } else {
            qWarning().noquote() << "[engine] settings_json failed:" << codeText(code)
                                 << threadError();
        }
        if (raw != nullptr && m_stringFree != nullptr)
            m_stringFree(raw);
    }
    if (settingsDocument.isEmpty()) {
        // Settings has #[serde(default)], so an empty object is the defaults.
        settingsDocument = QStringLiteral("{}");
        qWarning() << "[engine] using the built-in default settings document";
    }

    m_settingsPath = m_profileStore != nullptr
                         ? m_profileStore->settingsPath()
                         : QStringLiteral("built-in defaults");
    return settingsDocument;
}

void EngineBridge::beginSettingsApply()
{
    if (m_engine == nullptr || !m_ready)
        return;

    if (m_pendingSettingsDocument.isEmpty()) {
        bool retry = false;
        const QString prepared = prepareSettingsDocument(&retry);
        if (retry) {
            m_settingsApplyResult = QStringLiteral("settings_json busy (retrying)");
            ++m_settingsRetryCount;
            if (m_settingsRetryCount <= 40) {
                qInfo() << "[engine] settings read busy; retry" << m_settingsRetryCount
                        << "in" << m_settingsRetry.interval() << "ms";
                m_settingsRetry.start();
            } else {
                qWarning() << "[engine] settings read stayed busy; giving up";
            }
            updateStatus();
            emit statusChanged();
            return;
        }
        m_pendingSettingsDocument = prepared;
    }
    const QString document = m_pendingSettingsDocument;

    if (m_applySettingsAsync != nullptr) {
        const QByteArray utf8 = document.toUtf8();
        const qint32 code = m_applySettingsAsync(m_engine, utf8.constData());
        if (code == FERROUS_OK) {
            m_settingsApplyResult = QStringLiteral("queued (async)");
            m_settingsPending = true;
            m_settingsRetryCount = 0;
            m_state = QStringLiteral("applying");
            qInfo().noquote() << "[engine] apply_settings_async queued ("
                              << document.size() << "bytes); waiting for"
                              << "FERROUS_EV_SETTINGS_APPLIED";
            updateStatus();
            emit statusChanged();
            return;
        }

        if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            m_settingsApplyResult = codeText(code) + QStringLiteral(" (retrying)");
            ++m_settingsRetryCount;
            if (m_settingsRetryCount <= 40) {
                qInfo().noquote() << "[engine] apply_settings_async ->" << codeText(code)
                                  << "; retry" << m_settingsRetryCount << "in"
                                  << m_settingsRetry.interval() << "ms";
                m_settingsRetry.start();
            } else {
                qWarning() << "[engine] apply_settings_async stayed busy; giving up";
                m_pendingSettingsDocument.clear();
                m_lastError = threadError();
                m_startupSettingsApply = false;
                if (m_profileStore != nullptr)
                    m_profileStore->endStartupApply();
            }
            updateStatus();
            emit statusChanged();
            return;
        }

        m_settingsApplyResult = codeText(code);
        m_pendingSettingsDocument.clear();
        m_lastError = engineError();
        qWarning().noquote() << "[engine] apply_settings_async failed:" << codeText(code)
                             << m_lastError;
        m_startupSettingsApply = false;
        if (m_profileStore != nullptr)
            m_profileStore->endStartupApply();
        updateStatus();
        emit statusChanged();
        return;
    }

    // apply_settings_async exists only on the new DLL; this branch covers the
    // narrow case of start_async + poll_event but no async apply.
    if (m_applySettings != nullptr) {
        qWarning() << "[engine] apply_settings_async missing; applying synchronously";
        const QByteArray utf8 = document.toUtf8();
        const qint32 code = m_applySettings(m_engine, utf8.constData());
        m_settingsApplyResult = codeText(code) + QStringLiteral(" (sync fallback)");
        m_pendingSettingsDocument.clear();
        if (code == FERROUS_OK) {
            qInfo() << "[engine] apply_settings -> OK";
            if (m_profileStore != nullptr) {
                if (m_startupSettingsApply) {
                    m_profileStore->rebaseSettings(settingsJson());
                    m_profileStore->endStartupApply();
                } else {
                    m_profileStore->noteSettingsApplied(settingsJson());
                }
            }
            m_startupSettingsApply = false;
        } else {
            m_lastError = engineError();
            qWarning().noquote() << "[engine] apply_settings failed:" << codeText(code)
                                 << m_lastError;
            m_startupSettingsApply = false;
            if (m_profileStore != nullptr)
                m_profileStore->endStartupApply();
        }
        updateStatus();
        emit statusChanged();
    }
}

void EngineBridge::applySettingsAsync(const QString &json)
{
    if (m_engine == nullptr) {
        m_lastError = QStringLiteral("no engine handle");
        emit statusChanged();
        return;
    }
    if (json.trimmed().isEmpty()) {
        m_lastError = QStringLiteral("empty settings document");
        emit statusChanged();
        return;
    }

    m_pendingSettingsDocument = json;
    m_settingsRetryCount = 0;
    beginSettingsApply();
}

void EngineBridge::applyDefaultCollection()
{
    m_collectionRetry.stop();
    if (m_engine == nullptr || !m_ready)
        return;

    if (m_collectionJson == nullptr || m_setCollection == nullptr) {
        m_collectionApplyResult = QStringLiteral("not resolved");
        return;
    }

    // Re-apply the engine's own collection. This is an idempotent smoke test
    // (the shell never overwrites user data here). It is cheap, but the engine
    // can report busy/again while async work owns the slot; retry instead of
    // treating that transient code as a failure.
    char *raw = nullptr;
    const qint32 readCode = m_collectionJson(m_engine, &raw);
    if (readCode != FERROUS_OK || raw == nullptr) {
        m_collectionApplyResult = QStringLiteral("collection_json %1").arg(codeText(readCode));
        if (raw != nullptr && m_stringFree != nullptr)
            m_stringFree(raw);
        if (readCode == FERROUS_E_BUSY || readCode == FERROUS_E_AGAIN) {
            ++m_collectionRetryCount;
            if (m_collectionRetryCount <= 40) {
                qInfo().noquote() << "[engine] collection_json ->" << codeText(readCode)
                                  << "; retry" << m_collectionRetryCount;
                m_collectionRetry.start();
            }
        } else {
            qWarning().noquote() << "[engine] collection_json failed:"
                                 << codeText(readCode) << threadError();
        }
        return;
    }

    const qint32 code = m_setCollection(m_engine, raw);
    m_stringFree(raw);

    m_collectionApplyResult = codeText(code);
    if (code == FERROUS_OK) {
        m_collectionRetryCount = 0;
        qInfo() << "[engine] set_collection (defaults) -> OK";
    } else if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
        ++m_collectionRetryCount;
        if (m_collectionRetryCount <= 40) {
            qInfo().noquote() << "[engine] set_collection ->" << codeText(code)
                              << "; retry" << m_collectionRetryCount;
            m_collectionRetry.start();
        } else {
            qWarning() << "[engine] set_collection stayed busy; giving up";
        }
    } else {
        m_lastError = engineError();
        qWarning().noquote() << "[engine] set_collection failed:" << codeText(code)
                             << m_lastError;
    }

    updateStatus();
    emit statusChanged();
    refreshCollection();
}

void EngineBridge::applyStartupCollection()
{
    if (m_engine == nullptr || !m_ready)
        return;

    const QString saved = m_profileStore != nullptr ? m_profileStore->collectionDocument()
                                                    : QString();
    if (saved.trimmed().isEmpty()) {
        // First run or a corrupt/absent collection: the engine keeps its own
        // default and that becomes the baseline (no file is created).
        applyDefaultCollection();
        if (m_profileStore != nullptr)
            m_profileStore->rebaseCollection(collectionJson());
        qInfo() << "[profile] no saved collection; the engine default is the baseline";
        return;
    }

    m_startupCollectionPending = true;
    if (!setCollectionJson(saved)) {
        m_startupCollectionPending = false;
        qWarning().noquote()
            << "[profile] the saved collection was refused by the engine; keeping the "
               "engine default collection";
        applyDefaultCollection();
        if (m_profileStore != nullptr)
            m_profileStore->rebaseCollection(collectionJson());
        return;
    }

    if (!m_pendingCollectionSetDocument.isEmpty()) {
        // Busy: the 150 ms retry applies it; the note then rebases instead of
        // scheduling a write (startup establishes the baseline only).
        qInfo() << "[profile] saved collection queued for retry";
        return;
    }

    m_startupCollectionPending = false;
    if (m_profileStore != nullptr)
        m_profileStore->rebaseCollection(collectionJson());
    qInfo() << "[profile] saved collection applied at startup (baseline only)";
}

void EngineBridge::noteCollectionCurrent()
{
    if (m_profileStore != nullptr && !m_collectionJsonText.isEmpty())
        m_profileStore->noteCollectionChanged(m_collectionJsonText);
}

// ---------------------------------------------------------------- collection

bool EngineBridge::setCollectionJson(const QString &json)
{
    m_collectionSetRetry.stop();
    m_collectionSetRetryCount = 0;

    if (m_engine == nullptr || !m_ready) {
        m_lastError = QStringLiteral("engine not ready");
        m_collectionApplyResult = m_lastError;
        emit statusChanged();
        return false;
    }
    if (m_setCollection == nullptr) {
        m_lastError = QStringLiteral("ferrous_engine_set_collection is not exported");
        m_collectionApplyResult = m_lastError;
        emit statusChanged();
        return false;
    }

    const QByteArray document = json.trimmed().toUtf8();
    if (document.isEmpty()) {
        m_lastError = QStringLiteral("empty collection document");
        m_collectionApplyResult = m_lastError;
        emit statusChanged();
        return false;
    }

    m_pendingCollectionSetDocument = QString::fromUtf8(document);
    return applyPendingCollectionSet();
}

bool EngineBridge::applyPendingCollectionSet()
{
    m_collectionSetRetry.stop();

    if (m_engine == nullptr || !m_ready || m_setCollection == nullptr
        || m_pendingCollectionSetDocument.isEmpty()) {
        return false;
    }

    const QByteArray document = m_pendingCollectionSetDocument.toUtf8();
    const qint32 code = m_setCollection(m_engine, document.constData());
    m_collectionApplyResult = codeText(code);

    if (code == FERROUS_OK) {
        m_pendingCollectionSetDocument.clear();
        m_collectionSetRetryCount = 0;
        qInfo() << "[engine] set_collection (import) -> OK";
        updateStatus();
        emit statusChanged();
        refreshCollection();
        if (m_startupCollectionPending) {
            m_startupCollectionPending = false;
            if (m_profileStore != nullptr)
                m_profileStore->rebaseCollection(collectionJson());
        } else {
            noteCollectionCurrent();
        }
        return true;
    }

    if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
        ++m_collectionSetRetryCount;
        if (m_collectionSetRetryCount <= 40) {
            qInfo().noquote() << "[engine] set_collection (import) ->" << codeText(code)
                              << "; retry" << m_collectionSetRetryCount;
            m_collectionSetRetry.start();
            emit statusChanged();
            return true; // queued, not applied yet
        }
    }

    m_lastError = engineError();
    m_pendingCollectionSetDocument.clear();
    qWarning().noquote() << "[engine] set_collection (import) failed:" << codeText(code)
                         << m_lastError;
    updateStatus();
    emit statusChanged();
    return false;
}

QString EngineBridge::kindLabelFromCatalog(const QString &kind)
{
    const QVariantMap entry = catalogEntry(kind);
    const QString label = entry.value(QStringLiteral("label")).toString();
    if (!label.isEmpty())
        return label;
    // A kind the DLL does not describe (an older payload, or a collection from a newer build):
    // show the raw discriminator and say so once, rather than keeping a second hand-written table.
    if (!m_unknownKindLogged.contains(kind)) {
        m_unknownKindLogged.insert(kind);
        qWarning().noquote() << "[sources] the catalog does not describe kind" << kind
                             << "; showing the raw name";
    }
    return kind;
}

QVariantMap EngineBridge::catalogEntry(const QString &kind) const
{
    for (const QVariant &item : m_sourceKinds) {
        const QVariantMap entry = item.toMap();
        if (entry.value(QStringLiteral("kind")).toString() == kind)
            return entry;
    }
    return {};
}

QVariantMap EngineBridge::kindInfo(const QString &kind) const
{
    return catalogEntry(kind);
}

bool EngineBridge::refreshSourceCatalog()
{
    if (m_sourceCatalogInjected)
        return true;
    m_sourceKinds.clear();
    m_sourceKindGroups.clear();
    if (m_sourceKindsFn == nullptr) {
        m_sourceCatalogStatus = QStringLiteral("ferrous_source_kinds_json is not exported");
        emit sourceCatalogChanged();
        return false;
    }
    char *raw = nullptr;
    const qint32 code = m_sourceKindsFn(m_engine, &raw);
    QString json;
    if (raw != nullptr) {
        json = QString::fromUtf8(raw);
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    }
    if (code != FERROUS_OK) {
        m_sourceCatalogStatus = QStringLiteral("ferrous_source_kinds_json -> %1")
                                    .arg(codeName(code));
        qWarning().noquote() << "[sources]" << m_sourceCatalogStatus;
        emit sourceCatalogChanged();
        return false;
    }
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        m_sourceCatalogStatus = QStringLiteral("source catalog parse error: %1")
                                    .arg(parseError.errorString());
        emit sourceCatalogChanged();
        return false;
    }
    const QJsonArray kinds = document.object().value(QStringLiteral("kinds")).toArray();
    QString lastGroup;
    int groupCount = 0;
    for (const QJsonValue &value : kinds) {
        const QVariantMap entry = value.toObject().toVariantMap();
        m_sourceKinds.append(entry);
        const QString group = entry.value(QStringLiteral("group")).toString();
        if (group != lastGroup) {
            if (!lastGroup.isEmpty() && !m_sourceKindGroups.isEmpty()) {
                QVariantMap previous = m_sourceKindGroups.last().toMap();
                previous.insert(QStringLiteral("count"), groupCount);
                m_sourceKindGroups[m_sourceKindGroups.size() - 1] = previous;
            }
            lastGroup = group;
            groupCount = 0;
            m_sourceKindGroups.append(QVariantMap {
                { QStringLiteral("key"), group },
                { QStringLiteral("label"), entry.value(QStringLiteral("group_label")) },
            });
        }
        ++groupCount;
    }
    if (!m_sourceKindGroups.isEmpty())
        m_sourceKindGroups[m_sourceKindGroups.size() - 1] =
            QVariantMap { { QStringLiteral("key"), lastGroup },
                          { QStringLiteral("label"),
                            m_sourceKindGroups.last().toMap().value(QStringLiteral("label")) },
                          { QStringLiteral("count"), groupCount } };
    m_sourceCatalogStatus = QStringLiteral("%1 kind(s) in %2 section(s)")
                                .arg(m_sourceKinds.size())
                                .arg(m_sourceKindGroups.size());
    qInfo().noquote() << "[sources] catalog:" << m_sourceCatalogStatus;
    emit sourceCatalogChanged();
    // Labels in the row model come from the catalog, so refresh them now.
    if (!m_collectionJsonText.isEmpty())
        refreshCollection();
    return true;
}

bool EngineBridge::injectSourceCatalogForVerify(const QString &json)
{
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        qWarning() << "[verify] injected catalog parse error:" << parseError.errorString();
        return false;
    }
    QJsonArray kinds;
    if (document.isArray())
        kinds = document.array();
    else if (document.isObject())
        kinds = document.object().value(QStringLiteral("kinds")).toArray();
    if (kinds.isEmpty()) {
        qWarning() << "[verify] injected catalog has no kinds";
        return false;
    }
    m_sourceKinds.clear();
    m_sourceKindGroups.clear();
    QString lastGroup;
    int groupCount = 0;
    for (const QJsonValue &value : kinds) {
        const QVariantMap entry = value.toObject().toVariantMap();
        m_sourceKinds.append(entry);
        const QString group = entry.value(QStringLiteral("group")).toString();
        if (group != lastGroup) {
            if (!lastGroup.isEmpty() && !m_sourceKindGroups.isEmpty()) {
                QVariantMap previous = m_sourceKindGroups.last().toMap();
                previous.insert(QStringLiteral("count"), groupCount);
                m_sourceKindGroups[m_sourceKindGroups.size() - 1] = previous;
            }
            lastGroup = group;
            groupCount = 0;
            m_sourceKindGroups.append(QVariantMap {
                { QStringLiteral("key"), group },
                { QStringLiteral("label"), entry.value(QStringLiteral("group_label")) },
            });
        }
        ++groupCount;
    }
    m_sourceCatalogInjected = true;
    m_sourceCatalogStatus = QStringLiteral("injected catalog: %1 kind(s)").arg(m_sourceKinds.size());
    emit sourceCatalogChanged();
    if (!m_collectionJsonText.isEmpty())
        refreshCollection();
    return true;
}

QString EngineBridge::sourceDefaultJson(const QString &kind) const
{
    const QVariantMap entry = catalogEntry(kind);
    if (entry.isEmpty())
        return {};
    const QVariantMap defaults = entry.value(QStringLiteral("default")).toMap();
    return QString::fromUtf8(
        QJsonDocument(QJsonObject::fromVariantMap(defaults)).toJson(QJsonDocument::Compact));
}

QString EngineBridge::sourceConfig(qulonglong id) const
{
    QString error;
    const auto items = rawCollectionSources(m_collectionJsonText, m_activeScene, &error);
    for (const auto &item : items) {
        if (item.first == id)
            return item.second;
    }
    return QStringLiteral("{}");
}

bool EngineBridge::addSourceKind(const QString &kind, const QString &name)
{
    const QVariantMap entry = catalogEntry(kind);
    if (entry.isEmpty()) {
        recordMutationError(QStringLiteral("add source '%1'").arg(kind), FERROUS_E_INVALID);
        return false;
    }
    if (entry.value(QStringLiteral("creatable")).toString() != QLatin1String("immediate")) {
        // Pick-first: the default is an empty device/file, so creating it would add a row that
        // cannot render. The caller opens the editor instead.
        m_collectionStatus = QStringLiteral("%1 needs a pick first").arg(kind);
        emit collectionChanged();
        return false;
    }
    const QVariantMap defaults = entry.value(QStringLiteral("default")).toMap();
    QJsonObject item {
        { QStringLiteral("name"),
          name.trimmed().isEmpty() ? entry.value(QStringLiteral("label")).toString()
                                   : name.trimmed() },
        { QStringLiteral("source"), QJsonObject::fromVariantMap(defaults) },
        { QStringLiteral("visible"), true },
    };
    if (kind == QLatin1String("group")) {
        // An empty group sits at the centre of the programme canvas.
        const QVariantMap canvas = canvasSize();
        item.insert(QStringLiteral("transform"),
                    QJsonObject { { "x", canvas.value(QStringLiteral("width")).toInt() / 2.0 },
                                  { "y", canvas.value(QStringLiteral("height")).toInt() / 2.0 },
                                  { "scale_x", 1.0 },
                                  { "scale_y", 1.0 } });
    }
    const QString json =
        QString::fromUtf8(QJsonDocument(item).toJson(QJsonDocument::Compact));
    return addSourceJson(m_activeScene, json);
}

bool EngineBridge::addSourceWithConfig(const QString &kind, const QString &sourceJson,
                                       const QString &name)
{
    return addSourceFromSource(kind, sourceJson, name);
}

bool EngineBridge::addSourceFromSource(const QString &kind, const QString &sourceText,
                                       const QString &name)
{
    const QString trimmed = sourceText.trimmed();
    if (trimmed.isEmpty() || !trimmed.startsWith(QLatin1Char('{'))) {
        recordMutationError(QStringLiteral("add source '%1'").arg(kind), FERROUS_E_INVALID);
        return false;
    }
    const QVariantMap entry = catalogEntry(kind);
    const QString itemName = name.trimmed().isEmpty()
        ? entry.value(QStringLiteral("label")).toString()
        : name.trimmed();
    // The source text is inserted verbatim: the pick's whole address (id + legacy mirror), with a
    // 64-bit adapter LUID that must not pass through QJsonValue's double.
    const QString item = QStringLiteral("{\"name\":%1,\"visible\":true,\"source\":%2}")
                             .arg(jsonStringLiteral(itemName.isEmpty() ? kind : itemName),
                                  trimmed);
    return addSourceJson(m_activeScene, item);
}

bool EngineBridge::applySourceConfig(qulonglong id, const QString &sourceText)
{
    const QString trimmed = sourceText.trimmed();
    if (trimmed.isEmpty() || !trimmed.startsWith(QLatin1Char('{'))) {
        recordMutationError(QStringLiteral("update source %1").arg(id), FERROUS_E_INVALID);
        return false;
    }
    const QString patch = QStringLiteral("{\"source\":%1}").arg(trimmed);
    return updateSourceJson(id, patch);
}

QString EngineBridge::editSourceField(const QString &sourceText, const QString &kind,
                                      const QString &field, const QVariant &value) const
{
    int root = rawSkipWs(sourceText, 0);
    if (root < 0 || root >= sourceText.size() || sourceText.at(root) != QLatin1Char('{'))
        return sourceText;
    QVector<RawField> fields;
    if (!rawObjectFields(sourceText, root, &fields))
        return sourceText;

    QString type;
    QString idField;
    bool numericChoice = false;
    const QVariantMap entry = catalogEntry(kind);
    for (const QVariant &item : entry.value(QStringLiteral("fields")).toList()) {
        const QVariantMap map = item.toMap();
        if (map.value(QStringLiteral("name")).toString() == field) {
            type = map.value(QStringLiteral("type")).toString();
            idField = map.value(QStringLiteral("id_field")).toString();
            const QVariant fallback = map.value(QStringLiteral("default"));
            const int fallbackType = fallback.metaType().id();
            numericChoice = fallbackType == QMetaType::Int || fallbackType == QMetaType::Double
                            || fallbackType == QMetaType::LongLong
                            || fallbackType == QMetaType::ULongLong;
        }
    }
    if (type.isEmpty())
        return sourceText;

    QJsonValue converted;
    if (type == QLatin1String("bool")) {
        converted = QJsonValue(value.toBool());
    } else if (type == QLatin1String("int")) {
        converted = QJsonValue(value.toInt());
    } else if (type == QLatin1String("float")) {
        converted = QJsonValue(value.toDouble());
    } else if (type == QLatin1String("id")) {
        converted = QJsonValue(static_cast<qint64>(value.toULongLong()));
    } else if (type == QLatin1String("size")) {
        const QVariantList size = value.toList();
        if (!value.isValid() || value.isNull() || size.size() != 2) {
            converted = QJsonValue(QJsonValue::Null);
        } else {
            converted = QJsonArray { size.at(0).toInt(), size.at(1).toInt() };
        }
    } else if (type == QLatin1String("color")) {
        QJsonArray bgra;
        if (value.metaType().id() == QMetaType::QColor) {
            const QColor colour = value.value<QColor>();
            bgra = QJsonArray { colour.blue(), colour.green(), colour.red(), colour.alpha() };
        } else {
            for (const QVariant &component : value.toList())
                bgra.append(component.toInt());
        }
        converted = bgra;
    } else if (type == QLatin1String("outline")) {
        QVariant colourValue;
        int width = 0;
        const QVariantMap map = value.toMap();
        if (map.contains(QStringLiteral("bgra"))) {
            colourValue = map.value(QStringLiteral("bgra"));
            width = map.value(QStringLiteral("width")).toInt();
        } else {
            const QVariantList pair = value.toList();
            if (pair.size() == 2) {
                colourValue = pair.at(0);
                width = pair.at(1).toInt();
            }
        }
        QJsonArray bgra;
        if (colourValue.metaType().id() == QMetaType::QColor) {
            const QColor colour = colourValue.value<QColor>();
            bgra = QJsonArray { colour.blue(), colour.green(), colour.red(), colour.alpha() };
        } else {
            for (const QVariant &component : colourValue.toList())
                bgra.append(component.toInt());
        }
        converted = QJsonArray { bgra, width };
    } else if (type == QLatin1String("choice") && numericChoice) {
        // A numeric choice (a monitor index) stays a number; a title/process stays a string.
        converted = QJsonValue(value.toInt());
    } else {
        converted = QJsonValue(value.toString());
    }

    const QString replacement = jsonText(converted);
    QString out = QStringLiteral("{");
    bool first = true;
    bool replaced = false;
    for (const RawField &rawField : fields) {
        if (!idField.isEmpty() && rawField.key == idField && rawField.key != field)
            continue; // a hand edit invalidates the stable id; the legacy value must win
        if (rawField.key == field) {
            if (!first)
                out += QLatin1Char(',');
            out += sourceText.mid(rawField.keyStart, rawField.keyEnd - rawField.keyStart);
            out += QLatin1Char(':');
            out += replacement;
            replaced = true;
        } else {
            if (!first)
                out += QLatin1Char(',');
            out += sourceText.mid(rawField.keyStart, rawField.keyEnd - rawField.keyStart);
            out += QLatin1Char(':');
            out += sourceText.mid(rawField.valueStart, rawField.valueEnd - rawField.valueStart);
        }
        first = false;
    }
    if (!replaced) {
        if (!first)
            out += QLatin1Char(',');
        out += jsonStringLiteral(field);
        out += QLatin1Char(':');
        out += replacement;
    }
    out += QLatin1Char('}');
    return out;
}

bool EngineBridge::captureListBlocking(int which, QString *json, QString *error)
{
    if (json == nullptr)
        return false;
    json->clear();
    CaptureListJsonFn enumerate = nullptr;
    switch (which) {
    case 0: enumerate = m_monitorsFn; break;
    case 1: enumerate = m_captureWindowsFn; break;
    case 2: enumerate = m_camerasFn; break;
    default: break;
    }
    // No m_engineMutex: the render thread holds that for every preview frame. reset() takes the
    // same call mutex before destroying the handle, so a captured pointer cannot dangle mid-call.
    QMutexLocker callLock(&m_engineCallMutex);
    if (m_engine == nullptr || enumerate == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("the capture enumeration entry point is missing");
        return false;
    }
    char *raw = nullptr;
    const qint32 code = enumerate(m_engine, &raw);
    if (raw != nullptr) {
        *json = QString::fromUtf8(raw);
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    }
    if (code != FERROUS_OK) {
        if (error != nullptr) {
            const QString message = threadError();
            *error = message.isEmpty() ? codeName(code) : message;
        }
        return false;
    }
    return true;
}

void EngineBridge::refreshDeviceLists(const QStringList &names)
{
    // A verify fixture is the environment for the run: a real enumeration would replace it
    // between two evidence ticks.
    if (m_deviceListsInjected)
        return;
    const QSet<QString> known { QStringLiteral("monitors"), QStringLiteral("windows"),
                                QStringLiteral("cameras"), QStringLiteral("audio"),
                                QStringLiteral("obs_plugins") };
    for (const QString &name : names) {
        if (!known.contains(name))
            continue;
        if (name == QLatin1String("audio")) {
            if (m_audioDevicesJson == nullptr) {
                m_deviceListStates.insert(name, QStringLiteral("error"));
                emit deviceListsChanged();
                continue;
            }
            m_deviceListStates.insert(name, QStringLiteral("loading"));
            emit deviceListsChanged();
            requestAudioDevices();
            continue;
        }
        if (name == QLatin1String("obs_plugins")) {
            // Its own worker: the scan starts a host (up to 30 s + 10 s), so a second caller
            // while one runs would only be told `starting` by the ABI. Dropped, not queued.
            refreshObsTypes(false);
            continue;
        }
        if (m_deviceListsPending.contains(name))
            continue;
        if ((name == QLatin1String("monitors") && m_monitorsFn == nullptr)
            || (name == QLatin1String("windows") && m_captureWindowsFn == nullptr)
            || (name == QLatin1String("cameras") && m_camerasFn == nullptr)) {
            m_deviceListStates.insert(name, QStringLiteral("error"));
            continue;
        }
        m_deviceListsPending.insert(name);
        m_deviceListStates.insert(name, QStringLiteral("loading"));
        emit deviceListsChanged();

        int which = 0;
        if (name == QLatin1String("windows"))
            which = 1;
        else if (name == QLatin1String("cameras"))
            which = 2;
        const QPointer<EngineBridge> guard(this);
        struct ListTask final : public QRunnable {
            QPointer<EngineBridge> guard;
            int which = 0;
            QString name;
            void run() override
            {
                QString json;
                QString error;
                if (guard)
                    guard->captureListBlocking(which, &json, &error);
                QCoreApplication *app = QCoreApplication::instance();
                if (app == nullptr)
                    return;
                QMetaObject::invokeMethod(
                    app,
                    [guard = guard, which = which, name = name, json, error]() {
                        if (guard)
                            guard->onDeviceListLoaded(name, json, error);
                    },
                    Qt::QueuedConnection);
            }
        };
        auto *task = new ListTask;
        task->guard = guard;
        task->which = which;
        task->name = name;
        QThreadPool::globalInstance()->start(task);
    }
}

void EngineBridge::onDeviceListLoaded(const QString &name, const QString &json,
                                      const QString &error)
{
    m_deviceListsPending.remove(name);
    if (!error.isEmpty() || json.isEmpty()) {
        m_deviceListStates.insert(name, QStringLiteral("error"));
        qWarning().noquote() << "[capture]" << name << "enumeration failed:" << error;
        emit deviceListsChanged();
        return;
    }
    QString parseError;
    const QString key = name;
    const QVariantList list = listWithSourceText(json, key, &parseError);
    if (!parseError.isEmpty()) {
        m_deviceListStates.insert(name, QStringLiteral("error"));
        qWarning().noquote() << "[capture]" << name << "parse error:" << parseError;
        emit deviceListsChanged();
        return;
    }
    if (name == QLatin1String("monitors"))
        m_monitors = list;
    else if (name == QLatin1String("windows"))
        m_windows = list;
    else if (name == QLatin1String("cameras"))
        m_cameras = list;
    m_deviceListStates.insert(name, QStringLiteral("ready"));
    qInfo().noquote() << "[capture]" << name << ":" << list.size() << "entr(ies)";
    emit deviceListsChanged();
}

// --------------------------------------------------------------------------------------------
// OBS plugin sources (docs/PLAN-OBS-PLUGIN-HOST.md)
//
// Two ABI surfaces: the type list for Add Source, and one item's property tree plus its buttons
// for the Source tab. Every call that can block runs on the existing thread pool, serialised
// against reset() by m_engineCallMutex, exactly like the capture enumeration and the audio device
// switch. The GUI thread only ever parses an answer.
// --------------------------------------------------------------------------------------------

bool EngineBridge::choiceSourceExists(const QString &source) const
{
    if (source.isEmpty())
        return true; // an inline `options` choice needs no enumeration
    if (source == QLatin1String("monitors"))
        return m_monitorsFn != nullptr;
    if (source == QLatin1String("windows") || source == QLatin1String("windows.process_name"))
        return m_captureWindowsFn != nullptr;
    if (source == QLatin1String("cameras"))
        return m_camerasFn != nullptr;
    if (source == QLatin1String("audio_inputs") || source == QLatin1String("audio_outputs"))
        return m_audioDevicesJson != nullptr;
    if (source == QLatin1String("obs_plugins"))
        return m_obsTypesFn != nullptr;
    if (source == QLatin1String("plugins"))
        return false; // ferrous_plugin_sources_json still does not exist
    // scenes/collection_items come from the collection; `files` is a Qt file dialog.
    return true;
}

bool EngineBridge::choiceSourceAvailable(const QString &source) const
{
    return choiceSourceExists(source);
}

QVariantList EngineBridge::obsChoiceRows() const
{
    QVariantList out;
    bool videoSection = false;
    bool audioSection = false;
    const auto section = [](const QString &title) {
        return QVariantMap {
            { QStringLiteral("section"), true },
            { QStringLiteral("key"), QString() },
            { QStringLiteral("label"), title },
            { QStringLiteral("detail"), QString() },
            { QStringLiteral("value"), QString() },
            { QStringLiteral("sourceText"), QString() },
        };
    };
    for (const QVariant &value : m_obsTypes) {
        const QVariantMap type = value.toMap();
        const QString id = type.value(QStringLiteral("id")).toString();
        if (id.isEmpty())
            continue;
        const QString name = type.value(QStringLiteral("name")).toString();
        const bool video = type.value(QStringLiteral("video")).toBool();
        const bool audio = type.value(QStringLiteral("audio")).toBool();
        // The ABI reports no plugin/category field, so the only honest grouping axis is what it
        // does report: a video source versus an audio-only one.
        if (video && !videoSection) {
            out.append(section(QStringLiteral("Video sources")));
            videoSection = true;
        } else if (!video && !audioSection) {
            out.append(section(QStringLiteral("Audio sources")));
            audioSection = true;
        }
        QString label = name.isEmpty() ? id : name;
        if (type.value(QStringLiteral("duplicate_name")).toBool())
            label += QStringLiteral(" (%1)").arg(id);
        QString detail = id;
        if (video)
            detail += QStringLiteral(" · video");
        if (audio)
            detail += QStringLiteral(" · audio");
        // The ready `source` document: settings is a JSON *string* in the model
        // (SourceConfig::ObsPlugin), so a picked row creates an item that already parses.
        const QString sourceText =
            QStringLiteral("{\"kind\":\"obs_plugin\",\"type_id\":%1,\"name\":%2,\"settings\":\"{}\"}")
                .arg(jsonStringLiteral(id), jsonStringLiteral(name.isEmpty() ? id : name));
        out.append(QVariantMap {
            { QStringLiteral("section"), false },
            { QStringLiteral("key"), id },
            { QStringLiteral("label"), label },
            { QStringLiteral("detail"), detail },
            { QStringLiteral("value"), id },
            { QStringLiteral("sourceText"), sourceText },
        });
    }
    return out;
}

void EngineBridge::applyObsTypesSnapshot(const QString &json)
{
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    QVariantMap state;
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        state.insert(QStringLiteral("state"), QStringLiteral("error"));
        state.insert(QStringLiteral("reason"), QStringLiteral("parse_error"));
        state.insert(QStringLiteral("message"),
                     QStringLiteral("the OBS type list is not JSON: %1")
                         .arg(parseError.errorString()));
        m_obsHost = state;
        m_obsTypes.clear();
        return;
    }
    const QJsonObject root = document.object();
    const QJsonObject host = root.value(QStringLiteral("host")).toObject();
    const QJsonObject obs = root.value(QStringLiteral("obs")).toObject();
    state.insert(QStringLiteral("state"), root.value(QStringLiteral("state")).toString());
    state.insert(QStringLiteral("reason"), root.value(QStringLiteral("reason")).toString());
    state.insert(QStringLiteral("message"), root.value(QStringLiteral("message")).toString());
    state.insert(QStringLiteral("version"), obs.value(QStringLiteral("version")).toString());
    state.insert(QStringLiteral("obsDir"), obs.value(QStringLiteral("dir")).toString());
    state.insert(QStringLiteral("obsFound"), obs.value(QStringLiteral("found")).toBool());
    state.insert(QStringLiteral("hostPath"), host.value(QStringLiteral("path")).toString());
    state.insert(QStringLiteral("hostPresent"), host.value(QStringLiteral("present")).toBool());
    state.insert(QStringLiteral("count"), root.value(QStringLiteral("count")).toInt());
    state.insert(QStringLiteral("limit"), root.value(QStringLiteral("limit")).toInt());
    state.insert(QStringLiteral("truncated"), root.value(QStringLiteral("truncated")).toBool());
    state.insert(QStringLiteral("ageMs"), root.value(QStringLiteral("age_ms")).toDouble());
    m_obsHost = state;
    m_obsTypes.clear();
    for (const QJsonValue &value : root.value(QStringLiteral("types")).toArray())
        m_obsTypes.append(value.toObject().toVariantMap());
}

bool EngineBridge::obsTypesBlocking(bool rescan, QString *json, QString *error)
{
    if (json == nullptr)
        return false;
    json->clear();
    QMutexLocker callLock(&m_engineCallMutex);
    if (m_engine == nullptr || m_obsTypesFn == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("ferrous_obs_source_types_json is not available");
        return false;
    }
    if (rescan && m_obsTypesRefreshFn != nullptr)
        m_obsTypesRefreshFn(m_engine); // cheap: forgets the cache, starts nothing
    char *raw = nullptr;
    const qint32 code = m_obsTypesFn(m_engine, &raw);
    if (raw != nullptr) {
        *json = QString::fromUtf8(raw);
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    }
    if (code != FERROUS_OK) {
        if (error != nullptr) {
            const QString message = threadError();
            *error = message.isEmpty() ? codeName(code) : message;
        }
        return false;
    }
    return true;
}

void EngineBridge::refreshObsTypes(bool rescan)
{
    if (m_deviceListsInjected || m_obsInjected)
        return; // a verify fixture is the environment for the run
    if (m_deviceListsPending.contains(QStringLiteral("obs_plugins")))
        return; // one host at a time; the ABI would answer `starting` for a second caller
    m_deviceListStates.insert(QStringLiteral("obs_plugins"), QStringLiteral("loading"));
    if (m_obsTypesFn == nullptr) {
        m_obsHost = QVariantMap {
            { QStringLiteral("state"), QStringLiteral("error") },
            { QStringLiteral("reason"), QStringLiteral("missing_export") },
            { QStringLiteral("message"),
              QStringLiteral("ferrous_obs_source_types_json is not exported by this "
                             "ferrous_ffi.dll") },
        };
        m_obsTypes.clear();
        m_deviceListStates.insert(QStringLiteral("obs_plugins"), QStringLiteral("error"));
        emit deviceListsChanged();
        return;
    }
    m_deviceListsPending.insert(QStringLiteral("obs_plugins"));
    emit deviceListsChanged();

    const QPointer<EngineBridge> guard(this);
    struct ObsTypesTask final : public QRunnable {
        QPointer<EngineBridge> guard;
        bool rescan = false;
        void run() override
        {
            QString json;
            QString error;
            if (guard)
                guard->obsTypesBlocking(rescan, &json, &error);
            QCoreApplication *app = QCoreApplication::instance();
            if (app == nullptr)
                return;
            QMetaObject::invokeMethod(
                app,
                [guard = guard, json, error]() {
                    if (guard)
                        guard->onObsTypesLoaded(json, error);
                },
                Qt::QueuedConnection);
        }
    };
    auto *task = new ObsTypesTask;
    task->guard = guard;
    task->rescan = rescan;
    QThreadPool::globalInstance()->start(task);
}

void EngineBridge::onObsTypesLoaded(const QString &json, const QString &error)
{
    m_deviceListsPending.remove(QStringLiteral("obs_plugins"));
    if (!error.isEmpty() || json.isEmpty()) {
        m_obsHost = QVariantMap {
            { QStringLiteral("state"), QStringLiteral("error") },
            { QStringLiteral("reason"), QStringLiteral("call_failed") },
            { QStringLiteral("message"),
              error.isEmpty() ? QStringLiteral("the OBS type call returned nothing") : error },
        };
        m_obsTypes.clear();
        m_deviceListStates.insert(QStringLiteral("obs_plugins"), QStringLiteral("error"));
        qWarning().noquote() << "[obs] type scan failed:" << error;
        emit deviceListsChanged();
        return;
    }
    applyObsTypesSnapshot(json);
    const QString state = m_obsHost.value(QStringLiteral("state")).toString();
    // `starting` still carries the previous list (or none); the picker shows the state word.
    const bool failed = state == QLatin1String("error") || state == QLatin1String("not_found");
    m_deviceListStates.insert(QStringLiteral("obs_plugins"),
                              failed ? QStringLiteral("error") : QStringLiteral("ready"));
    qInfo().noquote() << "[obs] types:" << m_obsTypes.size() << "| state:" << state
                      << "| reason:" << m_obsHost.value(QStringLiteral("reason")).toString()
                      << "| version:" << m_obsHost.value(QStringLiteral("version")).toString()
                      << "| host:" << (m_obsHost.value(QStringLiteral("hostPresent")).toBool()
                                           ? "present" : "missing");
    emit deviceListsChanged();
}

// ---- one item's property tree -----------------------------------------------------------------

void EngineBridge::requestObsProperties(qulonglong id)
{
    if (id == 0)
        return;
    ObsRequest &request = m_obsRequests[id];
    const quint64 serial = ++m_obsSerial;
    request.want = serial;
    request.wantIsClick = false;
    request.wantName.clear();
    if (request.inFlight != 0) {
        // Supersede: the reply in flight may predate the edit, so it is dropped and one fresh
        // request follows when it lands. Nothing stale ever reaches the form.
        return;
    }
    startObsRequest(id, serial, false, QString());
}

void EngineBridge::clickObsProperty(qulonglong id, const QString &name)
{
    if (id == 0 || name.trimmed().isEmpty())
        return;
    ObsRequest &request = m_obsRequests[id];
    const quint64 serial = ++m_obsSerial;
    request.want = serial;
    request.wantIsClick = true;
    request.wantName = name;
    if (request.inFlight != 0)
        return; // superseded: the reply in flight is dropped when it lands
    startObsRequest(id, serial, true, name);
}

void EngineBridge::startObsRequest(qulonglong id, quint64 serial, bool click, const QString &name)
{
    ObsRequest &request = m_obsRequests[id];
    request.inFlight = serial;
    request.requests += 1;
    if (click) {
        request.clicks += 1;
        request.clickNames.append(name);
    }

    // The verify fixtures are read here, on the GUI thread, and handed to the worker as data so
    // a fixture swap cannot race a running task.
    const bool useFixture = m_obsInjected;
    const QString fixture = click ? m_obsClickFixture.value(id, m_obsTreeFixture.value(id))
                                  : m_obsTreeFixture.value(id);
    const int delayMs = m_obsVerifyDelayMs;

    const QPointer<EngineBridge> guard(this);
    struct ObsTask final : public QRunnable {
        QPointer<EngineBridge> guard;
        qulonglong id = 0;
        quint64 serial = 0;
        bool click = false;
        bool useFixture = false;
        int delayMs = 0;
        QString fixture;
        QString name;
        void run() override
        {
            QString json;
            if (guard)
                json = guard->obsPropertiesBlocking(id, useFixture, fixture, click, name);
            QCoreApplication *app = QCoreApplication::instance();
            if (app == nullptr)
                return;
            QMetaObject::invokeMethod(
                app,
                [guard = guard, id = id, serial = serial, click = click, json,
                 delayMs = delayMs]() {
                    if (!guard)
                        return;
                    if (delayMs > 0) {
                        // Verify only: delay the delivery so a superseding request can be
                        // proven. A one-shot, never a timer with a rate.
                        QTimer::singleShot(delayMs, guard.data(),
                                           [guard, id, serial, click, json]() {
                                               if (guard)
                                                   guard->onObsReplyArrived(id, serial, json,
                                                                            click);
                                           });
                        return;
                    }
                    guard->onObsReplyArrived(id, serial, json, click);
                },
                Qt::QueuedConnection);
        }
    };
    auto *task = new ObsTask;
    task->guard = guard;
    task->id = id;
    task->serial = serial;
    task->click = click;
    task->useFixture = useFixture;
    task->delayMs = delayMs;
    task->fixture = fixture;
    task->name = name;
    QThreadPool::globalInstance()->start(task);
}

namespace {

QString obsErrorEnvelope(const QString &text, bool timedOut, bool clicked)
{
    QString out = QStringLiteral("{\"ok\":false,\"state\":\"error\",\"properties\":[],"
                                 "\"settings\":{},\"error\":%1,\"timed_out\":%2,"
                                 "\"host_pid\":null")
                      .arg(jsonStringLiteral(text), timedOut ? QStringLiteral("true")
                                                             : QStringLiteral("false"));
    if (clicked)
        out += QStringLiteral(",\"updated\":false");
    out += QLatin1Char('}');
    return out;
}

QString obsNotRunningEnvelope(bool clicked)
{
    QString out = QStringLiteral("{\"ok\":true,\"state\":\"not_running\",\"properties\":[],"
                                 "\"settings\":{},\"error\":null,\"timed_out\":false,"
                                 "\"host_pid\":null");
    if (clicked)
        out += QStringLiteral(",\"updated\":false");
    out += QLatin1Char('}');
    return out;
}

} // namespace

QString EngineBridge::obsPropertiesBlocking(qulonglong id, bool useFixture, const QString &fixture,
                                            bool click, const QString &name)
{
    if (useFixture)
        return fixture.isEmpty() ? obsNotRunningEnvelope(click) : fixture;
    QMutexLocker callLock(&m_engineCallMutex);
    if (m_engine == nullptr)
        return obsErrorEnvelope(QStringLiteral("the engine is not running"), false, click);
    if (click && m_obsClickFn == nullptr)
        return obsErrorEnvelope(
            QStringLiteral("ferrous_obs_click_property is not exported by this ferrous_ffi.dll"),
            false, click);
    if (!click && m_obsPropertiesFn == nullptr)
        return obsErrorEnvelope(
            QStringLiteral("ferrous_obs_properties_json is not exported by this ferrous_ffi.dll"),
            false, click);
    char *raw = nullptr;
    qint32 code = FERROUS_OK;
    if (click) {
        const QByteArray utf8 = name.toUtf8();
        code = m_obsClickFn(m_engine, quint64(id), utf8.constData(), &raw);
    } else {
        code = m_obsPropertiesFn(m_engine, quint64(id), &raw);
    }
    QString json;
    if (raw != nullptr) {
        json = QString::fromUtf8(raw);
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    }
    if (code != FERROUS_OK) {
        const QString message = threadError();
        return obsErrorEnvelope(message.isEmpty() ? codeName(code) : message, false, click);
    }
    if (json.isEmpty())
        return obsErrorEnvelope(QStringLiteral("the OBS call returned no document"), false, click);
    return json;
}

void EngineBridge::onObsReplyArrived(qulonglong id, quint64 serial, const QString &json,
                                     bool click)
{
    auto it = m_obsRequests.find(id);
    if (it == m_obsRequests.end())
        return;
    ObsRequest &request = it.value();
    if (serial != request.want) {
        request.inFlight = 0;
        request.superseded += 1;
        const quint64 want = request.want;
        if (want != 0)
            startObsRequest(id, want, request.wantIsClick, request.wantName);
        return;
    }
    request.inFlight = 0;
    request.applied += 1;
    request.lastTree = json;
    emit obsPropertiesLoaded(id, json, click);
}

bool EngineBridge::writeObsSetting(qulonglong id, const QString &name, const QVariant &value)
{
    if (id == 0 || name.isEmpty())
        return false;
    const QString sourceText = sourceConfig(id);
    if (sourceText.isEmpty() || sourceText == QLatin1String("{}"))
        return false;
    QString kind;
    for (const QVariant &row : m_sources) {
        const QVariantMap map = row.toMap();
        if (map.value(QStringLiteral("id")).toULongLong() == id) {
            kind = map.value(QStringLiteral("kind")).toString();
            break;
        }
    }
    if (kind.isEmpty())
        return false;
    QJsonValue converted = QJsonValue::fromVariant(value);
    // A JS number arrives as a double; an integral one (an OBS colour, an int list value) must
    // stay an integer in the patch or the host's integer read fails.
    if (converted.isDouble()) {
        const double number = converted.toDouble();
        if (number >= -9007199254740992.0 && number <= 9007199254740992.0
            && number == std::floor(number))
            converted = QJsonValue(static_cast<qint64>(number));
    }
    QJsonObject patch;
    patch.insert(name, converted);
    const QString patchText =
        QString::fromUtf8(QJsonDocument(patch).toJson(QJsonDocument::Compact));
    // One key only: the OBS source merges a patch onto the settings it holds, so a value the form
    // does not show (a hidden property) is never overwritten by this write.
    const QString next = editSourceField(sourceText, kind, QStringLiteral("settings"), patchText);
    if (next.isEmpty() || next == sourceText)
        return false;
    m_obsRequests[id].lastPatch = patchText;
    if (!applySourceConfig(id, next))
        return false;
    // The source worker applies a patch within its 250 ms tick; reading the tree before that
    // would answer with the old value. One short single shot, never a repeating timer.
    m_obsWriteRefresh.insert(id);
    m_obsWriteRefreshTimer.start();
    return true;
}

QString EngineBridge::lastObsPatch(qulonglong id) const
{
    return m_obsRequests.value(id).lastPatch;
}

qint32 EngineBridge::retrySource(qulonglong id)
{
    if (id == 0)
        return FERROUS_E_INVALID;
    if (m_sourceRetryFn == nullptr)
        return FERROUS_E_UNSUPPORTED;
    if (m_engine == nullptr)
        return FERROUS_E_NOT_RUNNING;
    const qint32 code = m_sourceRetryFn(m_engine, quint64(id));
    qInfo().noquote() << "[obs] retry source" << id << "->" << codeName(code)
                      << threadError();
    return code;
}

void EngineBridge::rescanChoices(const QString &source)
{
    if (source == QLatin1String("obs_plugins")) {
        refreshObsTypes(true);
        return;
    }
    refreshChoices(source);
}

bool EngineBridge::injectObsTypesForVerify(const QString &json)
{
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        qWarning() << "[verify] injected OBS types parse error:" << parseError.errorString();
        return false;
    }
    m_obsInjected = true;
    applyObsTypesSnapshot(json);
    const QString state = m_obsHost.value(QStringLiteral("state")).toString();
    const bool failed = state == QLatin1String("error") || state == QLatin1String("not_found");
    m_deviceListStates.insert(QStringLiteral("obs_plugins"),
                              failed ? QStringLiteral("error") : QStringLiteral("ready"));
    emit deviceListsChanged();
    return true;
}

bool EngineBridge::injectObsPropertiesForVerify(qulonglong id, const QString &json)
{
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        qWarning() << "[verify] injected OBS properties parse error:" << parseError.errorString();
        return false;
    }
    m_obsInjected = true;
    m_obsTreeFixture.insert(id, json);
    return true;
}

bool EngineBridge::injectObsClickReplyForVerify(qulonglong id, const QString &json)
{
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        qWarning() << "[verify] injected OBS click reply parse error:"
                   << parseError.errorString();
        return false;
    }
    m_obsInjected = true;
    m_obsClickFixture.insert(id, json);
    return true;
}

void EngineBridge::setObsVerifyDelay(int ms)
{
    m_obsVerifyDelayMs = qMax(0, ms);
}

void EngineBridge::clearObsVerifyFixtures()
{
    m_obsInjected = false;
    m_obsTreeFixture.clear();
    m_obsClickFixture.clear();
    m_obsVerifyDelayMs = 0;
    m_obsRequests.clear();
}

QString EngineBridge::obsReport(qulonglong id) const
{
    const ObsRequest request = m_obsRequests.value(id);
    const QJsonObject object {
        { QStringLiteral("requests"), request.requests },
        { QStringLiteral("clicks"), request.clicks },
        { QStringLiteral("clickNames"), QJsonArray::fromStringList(request.clickNames) },
        { QStringLiteral("applied"), request.applied },
        { QStringLiteral("superseded"), request.superseded },
        { QStringLiteral("inFlight"), request.inFlight != 0 },
        { QStringLiteral("lastPatch"), request.lastPatch },
    };
    return QString::fromUtf8(QJsonDocument(object).toJson(QJsonDocument::Compact));
}

QString EngineBridge::lastObsTree(qulonglong id) const
{
    return m_obsRequests.value(id).lastTree;
}

bool EngineBridge::injectDeviceListsForVerify(const QString &json)
{
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        qWarning() << "[verify] injected device lists parse error:" << parseError.errorString();
        return false;
    }
    const QJsonObject root = document.object();
    const auto load = [&root](const QString &key, QVariantList *target) {
        const QJsonArray array = root.value(key).toArray();
        QVariantList out;
        for (const QJsonValue &value : array) {
            QVariantMap entry = value.toObject().toVariantMap();
            if (!entry.contains(QStringLiteral("sourceText"))) {
                const QVariantMap source = entry.value(QStringLiteral("source")).toMap();
                entry.insert(QStringLiteral("sourceText"),
                             QString::fromUtf8(QJsonDocument(QJsonObject::fromVariantMap(source))
                                                   .toJson(QJsonDocument::Compact)));
            }
            out.append(entry);
        }
        *target = out;
    };
    if (root.contains(QStringLiteral("monitors")))
        load(QStringLiteral("monitors"), &m_monitors);
    if (root.contains(QStringLiteral("windows")))
        load(QStringLiteral("windows"), &m_windows);
    if (root.contains(QStringLiteral("cameras")))
        load(QStringLiteral("cameras"), &m_cameras);
    if (root.contains(QStringLiteral("audioInputs"))) {
        m_audioInputs.clear();
        for (const QJsonValue &value : root.value(QStringLiteral("audioInputs")).toArray())
            m_audioInputs.append(value.toString());
    }
    if (root.contains(QStringLiteral("audioOutputs"))) {
        m_audioOutputs.clear();
        for (const QJsonValue &value : root.value(QStringLiteral("audioOutputs")).toArray())
            m_audioOutputs.append(value.toString());
    }
    for (const QString &key : { QStringLiteral("monitors"), QStringLiteral("windows"),
                                QStringLiteral("cameras"), QStringLiteral("audio") })
        m_deviceListStates.insert(key, QStringLiteral("ready"));
    m_deviceListsInjected = true;
    emit deviceListsChanged();
    return true;
}

// The M1 status text is what `ferrous_source_info` returns *in place of* an error for a plugin
// source (docs/PLAN-OBS-PLUGIN-HOST.md §2.4). The prefixes are the contract with
// crates/ferrous-capture/src/obs.rs and the verify case pins them.
static QString pluginStatusKind(const QString &text)
{    if (text.contains(QLatin1String("host failed")))
        return QStringLiteral("failed");
    if (text.contains(QLatin1String("host restarting")))
        return QStringLiteral("restarting");
    if (text.startsWith(QLatin1String("OBS plugin host starting")))
        return QStringLiteral("starting");
    if (text.startsWith(QLatin1String("OBS plugin host is running but has sent no picture"))
        || text.startsWith(
            QLatin1String("OBS plugin host is running but has not produced a picture yet")))
        return QStringLiteral("silent");
    return QStringLiteral("start_error");
}

QVariantMap EngineBridge::sourceStateFor(qulonglong id, const QString &kind) const
{
    QVariantMap state {
        { QStringLiteral("id"), QVariant::fromValue<qulonglong>(id) },
        { QStringLiteral("state"), QStringLiteral("unknown") },
        { QStringLiteral("statusKind"), QString() },
        { QStringLiteral("canRetry"), false },
        { QStringLiteral("width"), 0 },
        { QStringLiteral("height"), 0 },
        { QStringLiteral("error"), QString() },
    };
    const QVariantMap entry = catalogEntry(kind);
    if (entry.value(QStringLiteral("synthetic")).toBool())
        state.insert(QStringLiteral("state"), QStringLiteral("synthetic"));
    if (m_sourceInfoFn == nullptr || m_engine == nullptr)
        return state;
    quint32 width = 0;
    quint32 height = 0;
    char *raw = nullptr;
    const qint32 code = m_sourceInfoFn(m_engine, quint64(id), &width, &height, &raw);
    QString error;
    if (raw != nullptr) {
        error = QString::fromUtf8(raw);
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    } else if (code != FERROUS_OK) {
        error = threadError();
    }
    if (error.isEmpty()) {
        const auto cached = m_sourceErrorText.constFind(id);
        if (cached != m_sourceErrorText.constEnd())
            error = *cached;
    } else if (width > 0 && height > 0) {
        m_sourceErrorText.remove(id);
    }
    state.insert(QStringLiteral("width"), static_cast<int>(width));
    state.insert(QStringLiteral("height"), static_cast<int>(height));
    state.insert(QStringLiteral("error"), error);
    // Only the plugin kinds carry an M1 status; a Retry exists only for a gave-up budget.
    const bool pluginKind = kind == QLatin1String("obs_plugin") || kind == QLatin1String("plugin");
    if (pluginKind && !error.isEmpty()) {
        const QString statusKind = pluginStatusKind(error);
        state.insert(QStringLiteral("statusKind"), statusKind);
        state.insert(QStringLiteral("canRetry"), statusKind == QLatin1String("failed")
                                                     && m_sourceRetryFn != nullptr);
    }
    if (!error.isEmpty())
        state.insert(QStringLiteral("state"), QStringLiteral("error"));
    else if (width > 0 && height > 0)
        state.insert(QStringLiteral("state"), QStringLiteral("live"));
    else if (entry.value(QStringLiteral("synthetic")).toBool())
        state.insert(QStringLiteral("state"), QStringLiteral("synthetic"));
    else
        state.insert(QStringLiteral("state"), QStringLiteral("opening"));
    return state;
}

void EngineBridge::refreshSourceStates()
{
    QVariantList states;
    for (const QVariant &item : m_sources) {
        const QVariantMap row = item.toMap();
        const qulonglong id =
            row.value(QStringLiteral("id")).toULongLong();
        states.append(sourceStateFor(id, row.value(QStringLiteral("kind")).toString()));
    }
    m_sourceStates = states;
    emit sourceStatesChanged();
}

QVariantList EngineBridge::choicesFor(const QString &source) const
{
    QVariantList out;
    if (source == QLatin1String("monitors")) {
        for (const QVariant &value : m_monitors) {
            const QVariantMap monitor = value.toMap();
            QString label = monitor.value(QStringLiteral("friendly_name")).toString();
            if (label.isEmpty())
                label = monitor.value(QStringLiteral("device_name")).toString();
            label += QStringLiteral(" · %1 × %2")
                         .arg(monitor.value(QStringLiteral("width")).toInt())
                         .arg(monitor.value(QStringLiteral("height")).toInt());
            if (monitor.value(QStringLiteral("primary")).toBool())
                label += QStringLiteral(" · primary");
            const QString detail =
                QStringLiteral("%1 · %2 DPI")
                    .arg(monitor.value(QStringLiteral("device_name")).toString())
                    .arg(monitor.value(QStringLiteral("dpi")).toInt());
            out.append(QVariantMap {
                { QStringLiteral("key"), monitor.value(QStringLiteral("device_name")) },
                { QStringLiteral("label"), label },
                { QStringLiteral("detail"), detail },
                { QStringLiteral("value"), monitor.value(QStringLiteral("index")) },
                { QStringLiteral("sourceText"), monitor.value(QStringLiteral("sourceText")) },
            });
        }
    } else if (source == QLatin1String("windows")) {
        for (const QVariant &value : m_windows) {
            const QVariantMap window = value.toMap();
            const QString process = window.value(QStringLiteral("process_name")).toString();
            const QString detail =
                QStringLiteral("%1 · %2 × %3")
                    .arg(process.isEmpty() ? QStringLiteral("unknown process") : process)
                    .arg(window.value(QStringLiteral("width")).toInt())
                    .arg(window.value(QStringLiteral("height")).toInt());
            out.append(QVariantMap {
                { QStringLiteral("key"), window.value(QStringLiteral("hwnd")) },
                { QStringLiteral("label"), window.value(QStringLiteral("title")) },
                { QStringLiteral("detail"), detail },
                { QStringLiteral("value"), window.value(QStringLiteral("title")) },
                { QStringLiteral("sourceText"), window.value(QStringLiteral("sourceText")) },
            });
        }
    } else if (source == QLatin1String("cameras")) {
        for (const QVariant &value : m_cameras) {
            const QVariantMap camera = value.toMap();
            QString label = camera.value(QStringLiteral("name")).toString();
            const QString path = camera.value(QStringLiteral("device_path")).toString();
            if (camera.value(QStringLiteral("duplicate_name")).toBool() && !path.isEmpty()) {
                label += QStringLiteral(" (…%1)").arg(path.right(12));
            }
            out.append(QVariantMap {
                { QStringLiteral("key"), camera.value(QStringLiteral("key")) },
                { QStringLiteral("label"), label },
                { QStringLiteral("detail"),
                  path.isEmpty() ? QStringLiteral("no stable device path") : path },
                { QStringLiteral("value"), camera.value(QStringLiteral("id")) },
                { QStringLiteral("sourceText"), camera.value(QStringLiteral("sourceText")) },
            });
        }
    } else if (source == QLatin1String("audio_inputs")
               || source == QLatin1String("audio_outputs")) {
        const QVariantList &devices =
            source == QLatin1String("audio_inputs") ? m_audioInputs : m_audioOutputs;
        for (const QVariant &value : devices) {
            const QString name = value.toString();
            out.append(QVariantMap {
                { QStringLiteral("key"), name },
                { QStringLiteral("label"), name },
                { QStringLiteral("detail"),
                  source == QLatin1String("audio_inputs") ? QStringLiteral("input")
                                                          : QStringLiteral("output") },
                { QStringLiteral("value"), name },
                { QStringLiteral("sourceText"), QString() },
            });
        }
    } else if (source == QLatin1String("scenes")) {
        for (const QVariant &value : m_scenes) {
            const QVariantMap scene = value.toMap();
            out.append(QVariantMap {
                { QStringLiteral("key"), scene.value(QStringLiteral("id")) },
                { QStringLiteral("label"), scene.value(QStringLiteral("name")) },
                { QStringLiteral("detail"),
                  scene.value(QStringLiteral("active")).toBool() ? QStringLiteral("current scene")
                                                                 : QString() },
                { QStringLiteral("value"), scene.value(QStringLiteral("name")) },
                { QStringLiteral("sourceText"), QString() },
            });
        }
    } else if (source == QLatin1String("collection_items")) {
        for (const QVariant &value : m_sources) {
            const QVariantMap row = value.toMap();
            out.append(QVariantMap {
                { QStringLiteral("key"), row.value(QStringLiteral("id")) },
                { QStringLiteral("label"), row.value(QStringLiteral("name")) },
                { QStringLiteral("detail"), row.value(QStringLiteral("kindLabel")) },
                { QStringLiteral("value"), row.value(QStringLiteral("id")) },
                { QStringLiteral("sourceText"), QString() },
            });
        }
    } else if (source == QLatin1String("obs_plugins")) {
        // The OBS type picker: grouped rows, each carrying the ready `source` document.
        out = obsChoiceRows();
    } else if (source == QLatin1String("windows.process_name")) {
        QStringList seen;
        for (const QVariant &value : m_windows) {
            const QString process =
                value.toMap().value(QStringLiteral("process_name")).toString();
            if (process.isEmpty() || seen.contains(process))
                continue;
            seen.append(process);
            out.append(QVariantMap {
                { QStringLiteral("key"), process },
                { QStringLiteral("label"), process },
                { QStringLiteral("detail"), QStringLiteral("application") },
                { QStringLiteral("value"), process },
                { QStringLiteral("sourceText"), QString() },
            });
        }
    }
    return out;
}

void EngineBridge::refreshChoices(const QString &source)
{
    QStringList lists;
    if (source == QLatin1String("monitors"))
        lists << QStringLiteral("monitors");
    else if (source == QLatin1String("windows")
             || source == QLatin1String("windows.process_name"))
        lists << QStringLiteral("windows");
    else if (source == QLatin1String("cameras"))
        lists << QStringLiteral("cameras");
    else if (source == QLatin1String("audio_inputs") || source == QLatin1String("audio_outputs"))
        lists << QStringLiteral("audio");
    else if (source == QLatin1String("obs_plugins"))
        lists << QStringLiteral("obs_plugins");
    // scenes/collection_items come from the collection, which is already current.
    if (!lists.isEmpty())
        refreshDeviceLists(lists);
}

bool EngineBridge::refreshCollection()
{
    m_collectionRefreshTimer.stop();
    if (m_engine == nullptr || m_collectionJson == nullptr) {
        m_collectionStatus = QStringLiteral("collection unavailable");
        emit collectionChanged();
        return false;
    }

    char *raw = nullptr;
    const qint32 code = m_collectionJson(m_engine, &raw);
    if (code != FERROUS_OK || raw == nullptr) {
        if (raw != nullptr && m_stringFree != nullptr)
            m_stringFree(raw);
        if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            if (++m_collectionRefreshAttempts <= 40)
                m_collectionRefreshTimer.start();
            m_collectionStatus = QStringLiteral("collection_json %1").arg(codeText(code));
        } else {
            m_collectionStatus = QStringLiteral("collection_json failed: %1").arg(codeText(code));
            qWarning().noquote() << "[collection] read failed:" << codeText(code)
                                 << threadError();
        }
        emit collectionChanged();
        return false;
    }

    const QString json = QString::fromUtf8(raw);
    if (m_stringFree != nullptr)
        m_stringFree(raw);

    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        m_collectionStatus = QStringLiteral("collection JSON parse error: %1")
                                 .arg(parseError.errorString());
        qWarning().noquote() << "[collection]" << m_collectionStatus;
        emit collectionChanged();
        return false;
    }

    const QJsonObject collection = document.object();
    const QJsonArray sceneArray = collection.value(QStringLiteral("scenes")).toArray();
    int active = collection.value(QStringLiteral("current")).toInt(0);
    if (sceneArray.isEmpty())
        active = 0;
    else
        active = qBound(0, active, sceneArray.size() - 1);

    QVariantList scenes;
    QVariantList sources;
    QString activeName;
    for (int i = 0; i < sceneArray.size(); ++i) {
        const QJsonObject scene = sceneArray.at(i).toObject();
        const QJsonArray items = scene.value(QStringLiteral("items")).toArray();
        const QString name = scene.value(QStringLiteral("name")).toString();
        QVariantMap row;
        row.insert(QStringLiteral("id"), i);
        row.insert(QStringLiteral("index"), i);
        row.insert(QStringLiteral("name"), name);
        row.insert(QStringLiteral("active"), i == active);
        row.insert(QStringLiteral("sourceCount"), items.size());
        scenes.append(row);

        if (i != active)
            continue;
        activeName = name;
        // The raw `source` text per item: never re-serialised, so a 64-bit adapter LUID survives
        // into the editor verbatim.
        QString rawError;
        const auto rawItems = rawCollectionSources(json, active, &rawError);
        for (int j = 0; j < items.size(); ++j) {
            const QJsonObject item = items.at(j).toObject();
            const QJsonObject source = item.value(QStringLiteral("source")).toObject();
            const QJsonObject transform = item.value(QStringLiteral("transform")).toObject();
            const QString kind = source.value(QStringLiteral("kind")).toString();
            const QVariantMap catalog = catalogEntry(kind);
            QVariantMap sourceRow;
            sourceRow.insert(QStringLiteral("id"),
                             QVariant::fromValue<qulonglong>(
                                 item.value(QStringLiteral("id")).toVariant().toULongLong()));
            sourceRow.insert(QStringLiteral("index"), j);
            sourceRow.insert(QStringLiteral("scene"), active);
            sourceRow.insert(QStringLiteral("name"),
                             item.value(QStringLiteral("name")).toString());
            sourceRow.insert(QStringLiteral("kind"), kind);
            sourceRow.insert(QStringLiteral("kindLabel"), kindLabelFromCatalog(kind));
            sourceRow.insert(QStringLiteral("synthetic"),
                             catalog.value(QStringLiteral("synthetic")).toBool());
            sourceRow.insert(QStringLiteral("sourceText"),
                             j < rawItems.size() ? rawItems.at(j).second
                                                 : QStringLiteral("{}"));
            sourceRow.insert(QStringLiteral("visible"),
                             item.value(QStringLiteral("visible")).toBool(true));
            sourceRow.insert(QStringLiteral("locked"),
                             item.value(QStringLiteral("locked")).toBool(false));
            // Scene groups: `parent` is 0 for a top-level item (absent/null in the document).
            sourceRow.insert(QStringLiteral("parent"),
                             QVariant::fromValue<qulonglong>(
                                 item.value(QStringLiteral("parent")).toVariant().toULongLong()));
            sourceRow.insert(QStringLiteral("collapsed"),
                             item.value(QStringLiteral("collapsed")).toBool(false));
            sourceRow.insert(QStringLiteral("isGroup"), kind == QLatin1String("group"));
            // A group's volume/mute are the only audio fields that apply to it (they multiply down).
            sourceRow.insert(QStringLiteral("audioVolume"),
                             item.value(QStringLiteral("audio_volume")).toDouble(1.0));
            sourceRow.insert(QStringLiteral("audioMuted"),
                             item.value(QStringLiteral("audio_muted")).toBool(false));
            sourceRow.insert(QStringLiteral("x"), transform.value(QStringLiteral("x")).toDouble(0));
            sourceRow.insert(QStringLiteral("y"), transform.value(QStringLiteral("y")).toDouble(0));
            sourceRow.insert(QStringLiteral("scaleX"),
                             transform.value(QStringLiteral("scale_x")).toDouble(1));
            sourceRow.insert(QStringLiteral("scaleY"),
                             transform.value(QStringLiteral("scale_y")).toDouble(1));
            sourceRow.insert(QStringLiteral("opacity"),
                             transform.value(QStringLiteral("opacity")).toDouble(1));
            // The canvas editor (docs/wip/ui-parity/CANVAS-EDITING.md) needs the
            // whole placed box, not just position and scale; these are the two
            // parts of the transform `setSourceTransform` does not carry.
            sourceRow.insert(QStringLiteral("rotation"),
                             transform.value(QStringLiteral("rotation")).toDouble(0));
            const QJsonArray crop = transform.value(QStringLiteral("crop")).toArray();
            sourceRow.insert(QStringLiteral("cropLeft"), crop.size() == 4 ? crop.at(0).toInt() : 0);
            sourceRow.insert(QStringLiteral("cropTop"), crop.size() == 4 ? crop.at(1).toInt() : 0);
            sourceRow.insert(QStringLiteral("cropRight"),
                             crop.size() == 4 ? crop.at(2).toInt() : 0);
            sourceRow.insert(QStringLiteral("cropBottom"),
                             crop.size() == 4 ? crop.at(3).toInt() : 0);
            sources.append(sourceRow);
        }
    }

    m_sourceRows = buildSourceTree(sources);
    m_scenes = scenes;
    m_sources = sources;
    m_activeScene = active;
    m_activeSceneName = activeName;
    m_collectionJsonText = json;
    m_collectionRefreshAttempts = 0;
    if (m_collectionStatus.isEmpty()
        || m_collectionStatus.startsWith(QLatin1String("collection_json"))) {
        m_collectionStatus = QStringLiteral("%1 scene(s) · %2 source(s) in active scene")
                                 .arg(m_scenes.size())
                                 .arg(m_sources.size());
    }

    emit collectionChanged();
    return true;
}

// Annotates the flat rows (engine order) with the group tree fields and returns the rows in tree
// order: a group, then its members in list order, depth first, minus everything under a collapsed
// group. `flat` keeps the engine order, so every positional consumer (and `moveSource`) is
// unchanged; each row gains depth, childCount and effectiveVisible. A parent id that is not in the
// scene (a corrupt document the engine would have repaired) is treated as top level.
QVariantList EngineBridge::buildSourceTree(QVariantList &flat)
{
    const int count = int(flat.size());
    QVector<QVariantMap> rows;
    rows.reserve(count);
    QHash<qulonglong, int> at;
    for (int i = 0; i < count; ++i) {
        rows.append(flat.at(i).toMap());
        at.insert(rows.constLast().value(QStringLiteral("id")).toULongLong(), i);
    }
    QVector<int> parent(count, -1);
    for (int i = 0; i < count; ++i) {
        const qulonglong id = rows.at(i).value(QStringLiteral("parent")).toULongLong();
        if (id != 0 && at.contains(id) && at.value(id) != i)
            parent[i] = at.value(id);
    }
    QVector<int> childCount(count, 0);
    QVector<QVector<int>> children(count);
    QVector<int> top;
    for (int i = 0; i < count; ++i) {
        if (parent.at(i) < 0) {
            top.append(i);
        } else {
            childCount[parent.at(i)] += 1;
            children[parent.at(i)].append(i);
        }
    }
    // 17 hops is one past the engine's depth limit: a chain longer than that is a cycle.
    constexpr int kMaxHops = 17;
    QVector<int> depth(count, 0);
    QVector<bool> effectiveVisible(count, true);
    QVector<bool> underCollapsed(count, false);
    for (int i = 0; i < count; ++i) {
        bool shown = rows.at(i).value(QStringLiteral("visible")).toBool();
        bool hidden = false;
        int hops = 0;
        for (int p = parent.at(i); p >= 0 && hops < kMaxHops; p = parent.at(p), ++hops) {
            shown = shown && rows.at(p).value(QStringLiteral("visible")).toBool();
            hidden = hidden || rows.at(p).value(QStringLiteral("collapsed")).toBool();
        }
        depth[i] = hops;
        effectiveVisible[i] = shown;
        underCollapsed[i] = hidden;
    }
    for (int i = 0; i < count; ++i) {
        rows[i].insert(QStringLiteral("depth"), depth.at(i));
        rows[i].insert(QStringLiteral("childCount"), childCount.at(i));
        rows[i].insert(QStringLiteral("effectiveVisible"), effectiveVisible.at(i));
        flat[i] = rows.at(i);
    }
    QVariantList tree;
    QVector<bool> placed(count, false);
    // Explicit stack, so a deep or corrupt chain cannot overflow.
    QVector<int> stack;
    for (int t = int(top.size()) - 1; t >= 0; --t)
        stack.append(top.at(t));
    while (!stack.isEmpty()) {
        const int i = stack.takeLast();
        if (placed.at(i))
            continue;
        placed[i] = true;
        QVariantMap row = rows.at(i);
        row.insert(QStringLiteral("treeIndex"), int(tree.size()));
        tree.append(row);
        if (rows.at(i).value(QStringLiteral("collapsed")).toBool())
            continue;
        const QVector<int> &kids = children.at(i);
        for (int k = int(kids.size()) - 1; k >= 0; --k)
            stack.append(kids.at(k));
    }
    // A member in a parent cycle is reachable from no top-level row; keep it visible at top level
    // rather than dropping it from the list (the engine refuses to store such a document).
    for (int i = 0; i < count; ++i) {
        if (!placed.at(i) && !underCollapsed.at(i)) {
            QVariantMap row = rows.at(i);
            row.insert(QStringLiteral("treeIndex"), int(tree.size()));
            tree.append(row);
        }
    }
    return tree;
}

bool EngineBridge::enqueueMutation(const QString &label,
                                   const std::function<qint32()> &operation)
{
    if (m_engine == nullptr) {
        recordMutationError(label, FERROUS_E_NOT_RUNNING);
        return false;
    }
    // Keep submission order: if another command is already waiting, queue this
    // one behind it rather than interleaving engine calls.
    if (!m_pendingMutations.isEmpty()) {
        m_pendingMutations.append(operation);
        m_collectionStatus = label + QStringLiteral(" queued");
        emit collectionChanged();
        return true;
    }

    const qint32 code = operation();
    if (code == FERROUS_OK) {
        m_collectionStatus = label + QStringLiteral(" OK");
        refreshCollection();
        noteCollectionCurrent();
        return true;
    }
    if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
        m_pendingMutations.append(operation);
        m_mutationAttempts = 0;
        m_collectionStatus = label + QStringLiteral(" %1 (retrying)").arg(codeText(code));
        m_mutationTimer.start();
        emit collectionChanged();
        return true;
    }
    recordMutationError(label, code);
    return false;
}

void EngineBridge::processMutations()
{
    m_mutationTimer.stop();
    if (m_engine == nullptr) {
        m_pendingMutations.clear();
        return;
    }

    while (!m_pendingMutations.isEmpty()) {
        const qint32 code = m_pendingMutations.constFirst()();
        if (code == FERROUS_OK) {
            m_pendingMutations.removeFirst();
            m_mutationAttempts = 0;
            refreshCollection();
            noteCollectionCurrent();
            continue;
        }
        if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            if (++m_mutationAttempts <= 40) {
                m_mutationTimer.start();
                return;
            }
            m_pendingMutations.removeFirst();
            m_mutationAttempts = 0;
            recordMutationError(QStringLiteral("mutation"), code);
            continue;
        }
        m_pendingMutations.removeFirst();
        m_mutationAttempts = 0;
        recordMutationError(QStringLiteral("mutation"), code);
    }
    emit collectionChanged();
}

void EngineBridge::recordMutationError(const QString &label, qint32 code)
{
    QString message = threadError();
    if (message.isEmpty())
        message = engineError();
    m_collectionStatus = label + QStringLiteral(" failed: ") + codeText(code);
    m_lastError = m_collectionStatus;
    if (!message.isEmpty())
        m_lastError += QStringLiteral(" — ") + message;
    qWarning().noquote() << "[collection]" << m_lastError;
    emit collectionChanged();
    emit statusChanged();
}

bool EngineBridge::addScene(const QString &name)
{
    if (m_sceneAdd == nullptr) {
        recordMutationError(QStringLiteral("add scene"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    const QString sceneName = name.trimmed().isEmpty()
        ? QStringLiteral("Scene %1").arg(m_scenes.size() + 1)
        : name.trimmed();
    const QByteArray utf8 = sceneName.toUtf8();
    return enqueueMutation(QStringLiteral("add scene '%1'").arg(sceneName), [this, utf8]() {
        quint32 index = 0;
        return m_sceneAdd(m_engine, utf8.constData(), &index);
    });
}

bool EngineBridge::removeScene(int index)
{
    if (m_sceneRemove == nullptr) {
        recordMutationError(QStringLiteral("remove scene"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    return enqueueMutation(QStringLiteral("remove scene %1").arg(index),
                           [this, index]() { return m_sceneRemove(m_engine, quint32(index)); });
}

bool EngineBridge::renameScene(int index, const QString &name)
{
    if (m_sceneRename == nullptr) {
        recordMutationError(QStringLiteral("rename scene"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    const QByteArray utf8 = name.toUtf8();
    return enqueueMutation(QStringLiteral("rename scene %1").arg(index),
                           [this, index, utf8]() {
                               return m_sceneRename(m_engine, quint32(index), utf8.constData());
                           });
}

bool EngineBridge::moveScene(int from, int to)
{
    if (m_sceneMove == nullptr) {
        recordMutationError(QStringLiteral("move scene"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    return enqueueMutation(QStringLiteral("move scene %1 -> %2").arg(from).arg(to),
                           [this, from, to]() {
                               return m_sceneMove(m_engine, quint32(from), quint32(to));
                           });
}

bool EngineBridge::setActiveScene(int index)
{
    if (m_sceneSetCurrent == nullptr) {
        recordMutationError(QStringLiteral("set active scene"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    return enqueueMutation(QStringLiteral("set active scene %1").arg(index),
                           [this, index]() {
                               return m_sceneSetCurrent(m_engine, quint32(index));
                           });
}

bool EngineBridge::addSource(const QString &kind, const QString &name)
{
    return addSourceKind(kind, name);
}

bool EngineBridge::addSourceJson(int scene, const QString &itemJson)
{
    if (m_sourceAdd == nullptr) {
        recordMutationError(QStringLiteral("add source"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    const QByteArray utf8 = itemJson.toUtf8();
    return enqueueMutation(QStringLiteral("add source to scene %1").arg(scene),
                           [this, scene, utf8]() {
                               quint64 id = 0;
                               return m_sourceAdd(m_engine, quint32(scene), utf8.constData(), &id);
                           });
}

bool EngineBridge::removeSource(qulonglong id)
{
    if (m_sourceRemove == nullptr) {
        recordMutationError(QStringLiteral("remove source"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    m_sourceErrorText.remove(id);
    return enqueueMutation(QStringLiteral("remove source %1").arg(id),
                           [this, id]() { return m_sourceRemove(m_engine, quint64(id)); });
}

bool EngineBridge::renameSource(qulonglong id, const QString &name)
{
    if (m_sourceUpdate == nullptr) {
        recordMutationError(QStringLiteral("rename source"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    const QJsonObject patch { { "name", name } };
    const QByteArray utf8 = QJsonDocument(patch).toJson(QJsonDocument::Compact);
    return enqueueMutation(QStringLiteral("rename source %1").arg(id),
                           [this, id, utf8]() {
                               return m_sourceUpdate(m_engine, quint64(id), utf8.constData());
                           });
}

bool EngineBridge::moveSource(qulonglong id, int index)
{
    if (m_sourceMove == nullptr) {
        recordMutationError(QStringLiteral("move source"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    // Capture the active scene now: a queued retry must not follow a later
    // scene switch.
    const quint32 scene = quint32(m_activeScene);
    return enqueueMutation(QStringLiteral("move source %1 -> %2").arg(id).arg(index),
                           [this, id, index, scene]() {
                               return m_sourceMove(m_engine, quint64(id), scene,
                                                   quint32(index));
                           });
}

bool EngineBridge::setSourceLocked(qulonglong id, bool locked)
{
    if (m_sourceSetLocked == nullptr) {
        recordMutationError(QStringLiteral("lock source"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    return enqueueMutation(QStringLiteral("set source %1 locked=%2").arg(id).arg(locked),
                           [this, id, locked]() {
                               return m_sourceSetLocked(m_engine, quint64(id),
                                                        quint8(locked ? 1 : 0));
                           });
}

bool EngineBridge::setSourceVisible(qulonglong id, bool visible)
{
    if (m_sourceSetVisible == nullptr) {
        recordMutationError(QStringLiteral("set source visible"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    return enqueueMutation(QStringLiteral("set source %1 visible=%2").arg(id).arg(visible),
                           [this, id, visible]() {
                               return m_sourceSetVisible(m_engine, quint64(id),
                                                         quint8(visible ? 1 : 0));
                           });
}

bool EngineBridge::setSourceParent(qulonglong id, qulonglong parentId, bool keepVisual)
{
    if (m_sourceSetParent == nullptr) {
        recordMutationError(QStringLiteral("move source into group"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    return enqueueMutation(QStringLiteral("set source %1 parent=%2").arg(id).arg(parentId),
                           [this, id, parentId, keepVisual]() {
                               return m_sourceSetParent(m_engine, quint64(id), quint64(parentId),
                                                        quint8(keepVisual ? 1 : 0));
                           });
}

bool EngineBridge::setSourceCollapsed(qulonglong id, bool collapsed)
{
    if (m_sourceUpdate == nullptr) {
        recordMutationError(QStringLiteral("collapse group"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    const QJsonObject patch { { "collapsed", collapsed } };
    const QByteArray utf8 = QJsonDocument(patch).toJson(QJsonDocument::Compact);
    return enqueueMutation(QStringLiteral("set group %1 collapsed=%2").arg(id).arg(collapsed),
                           [this, id, utf8]() {
                               return m_sourceUpdate(m_engine, quint64(id), utf8.constData());
                           });
}

QVariantMap EngineBridge::canvasSize()
{
    int width = 1920;
    int height = 1080;
    const QJsonDocument document = QJsonDocument::fromJson(settingsJson().toUtf8());
    const QJsonObject video = document.object().value(QStringLiteral("video")).toObject();
    if (video.value(QStringLiteral("base_width")).toInt() > 0)
        width = video.value(QStringLiteral("base_width")).toInt();
    if (video.value(QStringLiteral("base_height")).toInt() > 0)
        height = video.value(QStringLiteral("base_height")).toInt();
    return QVariantMap { { QStringLiteral("width"), width }, { QStringLiteral("height"), height } };
}

bool EngineBridge::addGroup(double x, double y, const QString &name)
{
    const QVariantMap entry = catalogEntry(QStringLiteral("group"));
    const QVariantMap defaults = entry.isEmpty() ? QVariantMap { { QStringLiteral("kind"),
                                                                    QStringLiteral("group") } }
                                                 : entry.value(QStringLiteral("default")).toMap();
    const QJsonObject item {
        { QStringLiteral("name"), name.trimmed().isEmpty() ? QStringLiteral("Group") : name.trimmed() },
        { QStringLiteral("source"), QJsonObject::fromVariantMap(defaults) },
        { QStringLiteral("visible"), true },
        { QStringLiteral("transform"),
          QJsonObject { { "x", x }, { "y", y }, { "scale_x", 1.0 }, { "scale_y", 1.0 } } },
    };
    return addSourceJson(m_activeScene,
                         QString::fromUtf8(QJsonDocument(item).toJson(QJsonDocument::Compact)));
}

namespace {
// Progress of a multi-call group edit. A BUSY/AGAIN retry re-runs the whole queued lambda, so each
// engine call is guarded by the step it belongs to: nothing is added or moved twice.
struct GroupJob {
    quint64 group = 0;
    int step = 0;
};
} // namespace

bool EngineBridge::groupSources(const QVariantList &ids, const QString &name)
{
    if (m_sourceAdd == nullptr || m_sourceSetParent == nullptr || m_sourceMove == nullptr) {
        recordMutationError(QStringLiteral("group sources"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    QVector<quint64> members;
    double originX = 0;
    double originY = 0;
    int topIndex = -1;
    quint64 commonParent = 0;
    bool first = true;
    bool sameParent = true;
    for (const QVariant &value : ids) {
        const quint64 id = value.toULongLong();
        for (const QVariant &rowValue : m_sources) {
            const QVariantMap row = rowValue.toMap();
            if (row.value(QStringLiteral("id")).toULongLong() != id)
                continue;
            const double x = row.value(QStringLiteral("x")).toDouble();
            const double y = row.value(QStringLiteral("y")).toDouble();
            const quint64 parent = row.value(QStringLiteral("parent")).toULongLong();
            if (first) {
                originX = x;
                originY = y;
                commonParent = parent;
                first = false;
            } else {
                originX = std::min(originX, x);
                originY = std::min(originY, y);
                sameParent = sameParent && parent == commonParent;
            }
            topIndex = std::max(topIndex, row.value(QStringLiteral("index")).toInt());
            members.append(id);
            break;
        }
    }
    if (members.isEmpty()) {
        recordMutationError(QStringLiteral("group sources"), FERROUS_E_INVALID);
        return false;
    }
    // Members already inside one group are grouped inside it; a mixed selection goes to top level.
    const quint64 parentId = sameParent ? commonParent : 0;
    const QJsonObject item {
        { QStringLiteral("name"), name.trimmed().isEmpty() ? QStringLiteral("Group") : name.trimmed() },
        { QStringLiteral("source"), QJsonObject { { "kind", "group" } } },
        { QStringLiteral("visible"), true },
        { QStringLiteral("transform"),
          QJsonObject { { "x", originX }, { "y", originY }, { "scale_x", 1.0 }, { "scale_y", 1.0 } } },
    };
    const QByteArray utf8 = QJsonDocument(item).toJson(QJsonDocument::Compact);
    const quint32 scene = quint32(m_activeScene);
    const auto job = QSharedPointer<GroupJob>::create();
    return enqueueMutation(
        QStringLiteral("group %1 sources").arg(members.size()),
        [this, job, scene, utf8, parentId, members, topIndex]() -> qint32 {
            qint32 code = FERROUS_OK;
            if (job->step == 0) {
                quint64 id = 0;
                code = m_sourceAdd(m_engine, scene, utf8.constData(), &id);
                if (code != FERROUS_OK)
                    return code;
                job->group = id;
                m_lastGroupId = id;
                job->step = 1;
            }
            if (job->step == 1) {
                if (parentId != 0) {
                    code = m_sourceSetParent(m_engine, job->group, parentId, 1);
                    if (code != FERROUS_OK)
                        return code;
                }
                job->step = 2;
            }
            while (job->step - 2 < members.size()) {
                code = m_sourceSetParent(m_engine, members.at(job->step - 2), job->group, 1);
                if (code != FERROUS_OK)
                    return code;
                ++job->step;
            }
            if (job->step == 2 + members.size()) {
                // The group takes the top-most member's place in the draw order (OBS does the same).
                code = m_sourceMove(m_engine, job->group, scene, quint32(topIndex));
                if (code != FERROUS_OK)
                    return code;
                ++job->step;
            }
            return FERROUS_OK;
        });
}

bool EngineBridge::ungroupSource(qulonglong groupId)
{
    if (m_sourceSetParent == nullptr || m_sourceRemove == nullptr) {
        recordMutationError(QStringLiteral("ungroup"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    QVector<quint64> children;
    quint64 groupParent = 0;
    bool isGroup = false;
    for (const QVariant &rowValue : m_sources) {
        const QVariantMap row = rowValue.toMap();
        const quint64 id = row.value(QStringLiteral("id")).toULongLong();
        if (id == groupId) {
            isGroup = row.value(QStringLiteral("isGroup")).toBool();
            groupParent = row.value(QStringLiteral("parent")).toULongLong();
        } else if (row.value(QStringLiteral("parent")).toULongLong() == groupId) {
            children.append(id);
        }
    }
    if (!isGroup) {
        recordMutationError(QStringLiteral("ungroup"), FERROUS_E_INVALID);
        return false;
    }
    const auto job = QSharedPointer<GroupJob>::create();
    return enqueueMutation(
        QStringLiteral("ungroup %1").arg(groupId),
        [this, job, groupId, groupParent, children]() -> qint32 {
            // Children go to the group's own parent (top level for a top-level group), keeping
            // their picture where it is; only then is the now-empty group removed.
            while (job->step < children.size()) {
                const qint32 code = m_sourceSetParent(m_engine, children.at(job->step),
                                                      groupParent, 1);
                if (code != FERROUS_OK)
                    return code;
                ++job->step;
            }
            return m_sourceRemove(m_engine, quint64(groupId));
        });
}

bool EngineBridge::setSourceTransform(qulonglong id, double x, double y, double scale,
                                      double opacity)
{
    if (m_sourceUpdate == nullptr) {
        recordMutationError(QStringLiteral("set source transform"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    const QJsonObject transform {
        { "x", x },
        { "y", y },
        { "scale_x", scale },
        { "scale_y", scale },
        { "opacity", qBound(0.0, opacity, 1.0) },
    };
    const QJsonObject patch { { "transform", transform } };
    const QByteArray utf8 = QJsonDocument(patch).toJson(QJsonDocument::Compact);
    return enqueueMutation(QStringLiteral("transform source %1").arg(id),
                           [this, id, utf8]() {
                               return m_sourceUpdate(m_engine, quint64(id), utf8.constData());
                           });
}

bool EngineBridge::updateSourceJson(qulonglong id, const QString &itemJson)
{
    if (m_sourceUpdate == nullptr) {
        recordMutationError(QStringLiteral("update source"), FERROUS_E_UNSUPPORTED);
        return false;
    }
    const QByteArray utf8 = itemJson.toUtf8();
    // The old text described the old config. Until the new one is tried, the row should say
    // "opening", not repeat an error that may no longer be true.
    m_sourceErrorText.remove(id);
    return enqueueMutation(QStringLiteral("update source %1").arg(id),
                           [this, id, utf8]() {
                               return m_sourceUpdate(m_engine, quint64(id), utf8.constData());
                           });
}

QString EngineBridge::sourceInfo(qulonglong id)
{
    QJsonObject object {
        { "id", static_cast<double>(id) },
        { "ok", false },
        { "code", FERROUS_E_UNSUPPORTED },
        { "width", 0 },
        { "height", 0 },
    };
    if (m_sourceInfoFn == nullptr)
        return QString::fromUtf8(QJsonDocument(object).toJson(QJsonDocument::Compact));

    quint32 width = 0;
    quint32 height = 0;
    char *raw = nullptr;
    const qint32 code = m_sourceInfoFn(m_engine, quint64(id), &width, &height, &raw);
    object.insert(QStringLiteral("ok"), code == FERROUS_OK);
    object.insert(QStringLiteral("code"), code);
    object.insert(QStringLiteral("width"), static_cast<int>(width));
    object.insert(QStringLiteral("height"), static_cast<int>(height));
    if (raw != nullptr) {
        object.insert(QStringLiteral("error"), QString::fromUtf8(raw));
        if (m_stringFree != nullptr)
            m_stringFree(raw);
    } else if (code != FERROUS_OK) {
        object.insert(QStringLiteral("error"), threadError());
    }
    return QString::fromUtf8(QJsonDocument(object).toJson(QJsonDocument::Compact));
}

QString EngineBridge::settingsJson()
{
    if (m_engine == nullptr || m_settingsJson == nullptr || m_stringFree == nullptr)
        return {};
    char *raw = nullptr;
    const qint32 code = m_settingsJson(m_engine, &raw);
    QString json;
    if (code == FERROUS_OK && raw != nullptr)
        json = QString::fromUtf8(raw);
    if (raw != nullptr)
        m_stringFree(raw);
    if (code != FERROUS_OK)
        qWarning().noquote() << "[engine] settings_json read failed:" << codeText(code);
    return json;
}

QString EngineBridge::snapshotPath()
{
    const QString pictures = QStandardPaths::writableLocation(QStandardPaths::PicturesLocation);
    const QString dir = QDir(pictures).filePath(QStringLiteral("Ferrous Studio"));
    QDir().mkpath(dir);
    return QDir(dir).filePath(
        QStringLiteral("ferrous-%1.png")
            .arg(QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd-HHmmss"))));
}

bool EngineBridge::fileExists(const QString &path) const
{
    // The engine's media source opens the transition path as given (a relative
    // path resolves against the process working directory), so QFileInfo is the
    // same question the engine answers when it tries to play the stinger.
    const QString trimmed = path.trimmed();
    if (trimmed.isEmpty())
        return false;
    return QFileInfo::exists(trimmed);
}

void EngineBridge::autoSelectEncoderForFreshProfile(const QStringList &available)
{
    if (m_autoEncoderDone || m_profileStore == nullptr || !m_ready)
        return;
    // A fresh store can hold an in-memory "{}" document, so `hasSettingsDocument()` is not a
    // reliable "the user has a profile" test; the file is.
    if (QFileInfo::exists(m_profileStore->settingsPath())
        || m_profileStore->origin() != QStringLiteral("fresh")) {
        return; // a migrated or saved profile is the user's choice, not a default
    }
    if (!available.contains(QStringLiteral("h264_nvenc")))
        return;
    if (m_settingsPending) {
        // Re-check after the startup apply settles; never race it.
        QTimer::singleShot(500, this,
                           [this, available] { autoSelectEncoderForFreshProfile(available); });
        return;
    }
    QJsonParseError parseError{};
    const QJsonDocument parsed = QJsonDocument::fromJson(settingsJson().toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !parsed.isObject())
        return;
    QJsonObject settings = parsed.object();
    const QJsonObject stream = settings.value(QStringLiteral("stream")).toObject();
    const QJsonObject record = settings.value(QStringLiteral("record")).toObject();
    const bool sameAsStream = record.value(QStringLiteral("same_as_stream")).toBool();
    const QString streamEncoder = stream.value(QStringLiteral("encoder"))
                                      .toObject()
                                      .value(QStringLiteral("encoder"))
                                      .toString();
    const QString recordEncoder = record.value(QStringLiteral("encoder"))
                                      .toObject()
                                      .value(QStringLiteral("encoder"))
                                      .toString();
    // Only replace the stock CPU default. Any other value is a deliberate choice.
    if ((!streamEncoder.isEmpty() && streamEncoder != QStringLiteral("libx264"))
        || (!sameAsStream && !recordEncoder.isEmpty()
            && recordEncoder != QStringLiteral("libx264"))) {
        return;
    }
    const auto tuned = [](QJsonObject encoder) {
        // The measured low-GPU profile: p3, no B-frames, look-ahead/multipass off. Same bitrate.
        encoder.insert(QStringLiteral("encoder"), QStringLiteral("h264_nvenc"));
        encoder.insert(QStringLiteral("preset"), QStringLiteral("p3"));
        encoder.insert(QStringLiteral("b_frames"), 0);
        encoder.insert(QStringLiteral("effort"), QStringLiteral("balanced"));
        return encoder;
    };
    QJsonObject nextStream = stream;
    nextStream.insert(QStringLiteral("encoder"),
                      tuned(stream.value(QStringLiteral("encoder")).toObject()));
    settings.insert(QStringLiteral("stream"), nextStream);
    if (!sameAsStream) {
        QJsonObject nextRecord = record;
        nextRecord.insert(QStringLiteral("encoder"),
                          tuned(record.value(QStringLiteral("encoder")).toObject()));
        settings.insert(QStringLiteral("record"), nextRecord);
    }
    m_autoEncoderDone = true;
    qInfo().noquote()
        << "[encoder] NVENC available on a fresh profile; using h264_nvenc p3, balanced effort";
    applySettingsAsync(QString::fromUtf8(QJsonDocument(settings).toJson(QJsonDocument::Compact)));
}

bool EngineBridge::saveCollectionTo(const QString &path)
{
    if (m_engine == nullptr) {
        recordMutationError(QStringLiteral("save collection"), FERROUS_E_NOT_RUNNING);
        return false;
    }
    // Read a fresh copy so the file matches the engine, not a stale cached one.
    refreshCollection();
    if (m_collectionJsonText.isEmpty()) {
        recordMutationError(QStringLiteral("save collection"), FERROUS_E_INVALID);
        return false;
    }

    const QFileInfo info(path);
    if (!QDir().mkpath(info.absolutePath())) {
        recordMutationError(QStringLiteral("save collection"), FERROUS_E_INVALID);
        return false;
    }
    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly)) {
        recordMutationError(QStringLiteral("save collection"), FERROUS_E_INVALID);
        return false;
    }
    const QByteArray bytes = m_collectionJsonText.toUtf8();
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        recordMutationError(QStringLiteral("save collection"), FERROUS_E_INVALID);
        return false;
    }
    m_collectionStatus = QStringLiteral("saved %1 (%2 bytes)")
                             .arg(info.fileName())
                             .arg(bytes.size());
    qInfo().noquote() << "[collection] saved" << QDir::toNativeSeparators(path)
                      << bytes.size() << "bytes";
    emit collectionChanged();
    return true;
}

void EngineBridge::pollEvents()
{
    if (m_engine == nullptr || m_pollEvent == nullptr)
        return;

    for (int i = 0; i < kMaxEventsPerTick; ++i) {
        FerrousEvent event{};
        event.struct_size = static_cast<quint32>(sizeof(FerrousEvent));
        event.payload_json = nullptr;

        const int result = m_pollEvent(m_engine, &event);
        if (result == 0)
            break;
        if (result < 0) {
            qWarning().noquote() << "[engine] poll_event failed:" << result
                                 << threadError();
            break;
        }

        QString payload;
        if (event.payload_json != nullptr) {
            payload = QString::fromUtf8(event.payload_json);
            if (m_stringFree != nullptr)
                m_stringFree(event.payload_json);
            event.payload_json = nullptr;
        }
        handleEvent(event, payload);
    }
}

void EngineBridge::handleEvent(const FerrousEvent &event, const QString &payload)
{
    QJsonObject object;
    const QJsonDocument document = QJsonDocument::fromJson(payload.toUtf8());
    if (document.isObject())
        object = document.object();

    QString kind = object.value(QStringLiteral("kind")).toString();
    if (kind.isEmpty())
        kind = eventKindName(event.kind);

    QString message = object.value(QStringLiteral("message")).toString();
    const bool error = isErrorEvent(event.kind);

    switch (event.kind) {
    case FERROUS_EV_ENGINE_STARTED: {
        // The only place the async lifecycle marks the engine ready.
        m_ready = true;
        m_state = QStringLiteral("running");
        m_settingsPending = false;
        const qint64 sinceShown = m_windowShown ? m_windowShownClock.elapsed() : -1;
        const qint64 appMs = m_appClock.isValid() ? m_appClock.elapsed() : -1;
        const qint64 startLatency = (m_asyncStartAtMs >= 0 && appMs >= m_asyncStartAtMs)
                                        ? appMs - m_asyncStartAtMs
                                        : -1;
        qInfo().noquote() << "[startup] ENGINE_STARTED observed at" << appMs
                          << "ms from app start (start_async requested at"
                          << m_asyncStartAtMs << "ms; completion within" << startLatency
                          << "ms) |"
                          << (sinceShown >= 0
                                  ? QStringLiteral("%1 ms after window show").arg(sinceShown)
                                  : QStringLiteral("before window show"))
                          << "(window shown at" << m_windowShownAtMs
                          << "ms) | first frame at" << m_firstFrameMs
                          << "ms after show | start_async call returned in"
                          << m_asyncStartMs << "ms";
        if (message.isEmpty())
            message = QStringLiteral("engine started");
        updateStatus();
        emit statusChanged();
        refreshSourceCatalog();
        // Collection first: no flash of the default "Scene" while the async
        // settings apply runs. Both are baselines, not writes.
        if (m_profileStore != nullptr)
            m_profileStore->beginStartupApply();
        applyStartupCollection();
        beginSettingsApply();
        break;
    }
    case FERROUS_EV_ENGINE_START_FAILED: {
        m_ready = false;
        m_state = QStringLiteral("failed");
        m_settingsPending = false;
        m_lastError = message.isEmpty() ? threadError() : message;
        if (message.isEmpty())
            message = QStringLiteral("engine start failed");
        qCritical().noquote() << "[engine] async start failed:" << message;
        updateStatus();
        emit statusChanged();
        break;
    }
    case FERROUS_EV_SETTINGS_APPLIED: {
        m_ready = true;
        m_state = QStringLiteral("running");
        m_settingsPending = false;
        m_settingsApplyResult = QStringLiteral("applied (async)");
        m_pendingSettingsDocument.clear();
        if (message.isEmpty())
            message = QStringLiteral("settings applied");
        qInfo() << "[engine] apply_settings_async completed (SETTINGS_APPLIED)";
        updateStatus();
        emit statusChanged();
        if (m_profileStore != nullptr) {
            const QString applied = settingsJson();
            if (m_startupSettingsApply) {
                // The startup apply only establishes the baseline; the first
                // real change after it writes.
                m_profileStore->rebaseSettings(applied);
                m_profileStore->endStartupApply();
            } else {
                m_profileStore->noteSettingsApplied(applied);
            }
        }
        m_startupSettingsApply = false;
        break;
    }
    case FERROUS_EV_SETTINGS_FAILED: {
        m_state = m_ready ? QStringLiteral("running") : QStringLiteral("starting");
        m_settingsPending = false;
        m_settingsApplyResult = codeText(event.code);
        m_pendingSettingsDocument.clear();
        if (!message.isEmpty())
            m_lastError = message;
        else
            m_lastError = engineError();
        if (message.isEmpty())
            message = QStringLiteral("settings failed: %1").arg(codeText(event.code));
        qWarning().noquote() << "[engine] apply_settings_async failed:"
                             << codeText(event.code) << message;
        updateStatus();
        emit statusChanged();
        // Leave the saved document on disk: the engine keeps its previous
        // settings, and the next start tries the file again. Do not write the
        // defaults over it.
        if (m_profileStore != nullptr)
            m_profileStore->endStartupApply();
        m_startupSettingsApply = false;
        break;
    }
    case FERROUS_EV_EVENTS_DROPPED: {
        const int dropped = object.value(QStringLiteral("dropped")).toInt();
        m_droppedEvents += dropped;
        message = QStringLiteral("%1 event%2 dropped (queue overflow)")
                      .arg(dropped)
                      .arg(dropped == 1 ? QString() : QStringLiteral("s"));
        qWarning().noquote() << "[engine] FFI event queue overflow:" << dropped
                             << "dropped; total" << m_droppedEvents;
        updateStatus();
        emit statusChanged();
        break;
    }
    case FERROUS_EV_DEVICE_LOST:
        m_lastError = message.isEmpty() ? QStringLiteral("GPU device lost") : message;
        if (message.isEmpty())
            message = QStringLiteral("GPU device lost");
        updateStatus();
        emit statusChanged();
        break;
    case FERROUS_EV_SOURCE_ERROR: {
        quint64 sourceId = quint64(event.subject_id);
        const QString text = message.isEmpty()
                ? object.value(QStringLiteral("message")).toString()
                : message;
        if (!text.isEmpty())
            m_lastSourceErrorText = text;
        // A capture error arrives with subject 0 and its source name as the message prefix
        // ("Missing camera: device not found: ..."). Attribute it by name so the row can show it.
        QString attributed = text;
        if (sourceId == 0) {
            const QString prefix = text.section(QLatin1Char(':'), 0, 0).trimmed();
            for (const QVariant &item : m_sources) {
                const QVariantMap row = item.toMap();
                if (row.value(QStringLiteral("name")).toString() == prefix) {
                    sourceId = row.value(QStringLiteral("id")).toULongLong();
                    attributed = text.mid(prefix.length() + 1).trimmed();
                    break;
                }
            }
        }
        if (sourceId != 0 && !attributed.isEmpty())
            m_sourceErrorText.insert(sourceId, attributed);
        // A source failed to open or lost its device. Its row state (and the engine's own error
        // text) is cached in the bridge, so refresh it here rather than waiting for the Sources
        // dock's 1 s poll: with the dock hidden that poll does not run, and the row kept saying
        // nothing about a source that was never opening. One info call per source, on an event
        // that only fires when a source actually breaks.
        refreshSourceStates();
        break;
    }
    default:
        break;
    }

    if (message.isEmpty())
        message = kind;

    // Output hand-off: the TikTok room ends with the stream it was made for.
    if ((event.kind == FERROUS_EV_OUTPUT_STOPPED || event.kind == FERROUS_EV_OUTPUT_FAILED)
        && event.subject_id == FERROUS_OUTPUT_STREAM) {
        emit streamOutputStopped();
    }

    // The Controls panel treats these events as the authoritative completion of
    // an accepted start/stop; FERROUS_OK only means "queued".
    if (event.kind == FERROUS_EV_OUTPUT_STARTED || event.kind == FERROUS_EV_OUTPUT_STOPPED
        || event.kind == FERROUS_EV_OUTPUT_FAILED) {
        emit outputEvent(event.kind, static_cast<int>(event.subject_id), payload);
    }

    // Keep the structured scene/source panels in step with engine-side
    // changes. Dropped-event notices carry no collection change and can repeat.
    if (m_ready && event.kind != FERROUS_EV_EVENTS_DROPPED)
        refreshCollection();

    appendEventLog(kind, message, error);
}

void EngineBridge::appendEventLog(const QString &kind, const QString &message, bool error)
{
    const QString line = QTime::currentTime().toString(QStringLiteral("HH:mm:ss.zzz")) +
                         QStringLiteral(" · ") + kind +
                         (message.isEmpty() ? QString()
                                            : QStringLiteral(" · ") + message);

    m_eventLog.append(line);
    while (m_eventLog.size() > kEventLogLimit)
        m_eventLog.removeFirst();

    ++m_eventCount;
    m_lastEventKind = kind;
    m_lastEvent = message;
    m_lastEventError = error;

    if (error)
        qWarning().noquote() << "[event]" << line;
    else
        qInfo().noquote() << "[event]" << line;

    emit eventsChanged();
    emit eventLogged(kind, message, error);
}

void EngineBridge::refreshStatus()
{
    if (m_engine == nullptr)
        return;

    if (m_statusJsonFn != nullptr && m_stringFree != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_statusJsonFn(m_engine, &raw);
        if (code == FERROUS_OK && raw != nullptr) {
            m_statusJson = QString::fromUtf8(raw);

            QJsonParseError parseError{};
            const QJsonDocument document = QJsonDocument::fromJson(m_statusJson.toUtf8(),
                                                                   &parseError);
            if (parseError.error == QJsonParseError::NoError && document.isObject()) {
                const QJsonObject object = document.object();
                const QString renderer = object.value(QStringLiteral("renderer")).toString();
                if (!renderer.isEmpty())
                    m_renderer = renderer;
                if (object.contains(QStringLiteral("scene_count")))
                    m_sceneCount = object.value(QStringLiteral("scene_count")).toInt(m_sceneCount);
                m_engineFps = object.value(QStringLiteral("fps")).toDouble(m_engineFps);
                const QString version = object.value(QStringLiteral("version")).toString();
                if (!version.isEmpty()) {
                    m_engineShortVersion = version;
                    if (m_engineVersion.isEmpty())
                        m_engineVersion = version;
                }

                const QString reportedState = object.value(QStringLiteral("state")).toString();
                if (m_state != QLatin1String("failed")) {
                    if (m_asyncStart && !m_ready) {
                        // Never report ready before ENGINE_STARTED.
                        m_state = QStringLiteral("starting");
                    } else if (m_settingsPending) {
                        m_state = QStringLiteral("applying");
                    } else if (!reportedState.isEmpty()) {
                        m_state = reportedState;
                    }
                }
            } else {
                qWarning().noquote() << "[engine] status_json parse error:"
                                     << parseError.errorString();
            }
        } else if (code == FERROUS_E_BUSY || code == FERROUS_E_AGAIN) {
            // Informational: the async worker owns the slot right now.
            qInfo().noquote() << "[engine] status_json ->" << codeText(code) << "(non-blocking)";
        } else {
            qWarning().noquote() << "[engine] status_json failed:" << codeText(code)
                                 << threadError();
        }
        if (raw != nullptr)
            m_stringFree(raw);
    }

    if (m_rendererFn != nullptr && m_stringFree != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_rendererFn(m_engine, &raw);
        if (code == FERROUS_OK && raw != nullptr) {
            const QString renderer = QString::fromUtf8(raw);
            if (!renderer.isEmpty())
                m_renderer = renderer;
        }
        if (raw != nullptr)
            m_stringFree(raw);
    }

    const QString error = engineError();
    if (error != m_lastError)
        m_lastError = error;

    // Same 1 Hz timer, one cheap non-blocking stats read: the device epoch and
    // recovery flags the preview banner needs, even with no Stats dock open.
    pollGpuStats();

    updateStatus();
    emit statusChanged();
}

void EngineBridge::updateStatus()
{
    if (m_engine == nullptr)
        return;

    if (m_state == QLatin1String("starting")) {
        m_status = QStringLiteral("engine: starting…");
    } else if (m_state == QLatin1String("applying")) {
        m_status = QStringLiteral("engine: applying…");
    } else if (m_state == QLatin1String("busy")) {
        m_status = QStringLiteral("engine: busy");
    } else if (m_state == QLatin1String("failed")) {
        m_status = QStringLiteral("engine: start failed");
    } else {
        QString shortRenderer = m_renderer.trimmed();
        if (shortRenderer.startsWith(QStringLiteral("GPU"))) {
            shortRenderer = QStringLiteral("GPU");
        } else if (shortRenderer.startsWith(QStringLiteral("CPU"))) {
            shortRenderer = QStringLiteral("CPU");
        } else if (shortRenderer.isEmpty()) {
            shortRenderer = QStringLiteral("running");
        }

        m_status = QStringLiteral("engine: %1").arg(shortRenderer);
        if (!m_engineShortVersion.isEmpty())
            m_status += QStringLiteral(" · v%1").arg(m_engineShortVersion);
        m_status += QStringLiteral(" · %1 scene%2")
                        .arg(m_sceneCount)
                        .arg(m_sceneCount == 1 ? QString() : QStringLiteral("s"));
    }

    QStringList lines;
    lines.append(QStringLiteral("DLL: ") + m_libraryPath);
    lines.append(QStringLiteral("Version: ") + m_engineVersion);
    lines.append(QStringLiteral("ABI: ") + m_abiVersionText);
    lines.append(QStringLiteral("State: ") + m_state +
                 (m_ready ? QStringLiteral(" · ready") : QStringLiteral(" · not ready")));
    lines.append(QStringLiteral("Lifecycle: ") +
                 (m_asyncStart ? QStringLiteral("async (start_async + poll_event)")
                               : QStringLiteral("sync fallback")));
    lines.append(QStringLiteral("Renderer: ") +
                 (m_renderer.isEmpty() ? QStringLiteral("unknown") : m_renderer));
    lines.append(QStringLiteral("Scenes: %1").arg(m_sceneCount));
    lines.append(QStringLiteral("FPS: %1").arg(m_engineFps, 0, 'f', 1));
    lines.append(QStringLiteral("Settings apply: ") + m_settingsApplyResult +
                 QStringLiteral(" (") + native(m_settingsPath) + QLatin1Char(')'));
    lines.append(QStringLiteral("Collection apply: ") + m_collectionApplyResult);
    lines.append(QStringLiteral("Events: %1 · dropped: %2")
                     .arg(m_eventCount)
                     .arg(m_droppedEvents));
    if (!m_lastEvent.isEmpty())
        lines.append(QStringLiteral("Last event: ") + m_lastEventKind +
                     QStringLiteral(" · ") + m_lastEvent);
    lines.append(QStringLiteral("Last error: ") +
                 (m_lastError.isEmpty() ? QStringLiteral("none") : m_lastError));
    m_detail = lines.join(QLatin1Char('\n'));
}

// ------------------------------------------------------------ shared preview

bool EngineBridge::previewSharedResolved() const
{
    return m_previewSupported != nullptr && m_previewEnable != nullptr
        && m_previewDisable != nullptr && m_previewAcquire != nullptr
        && m_previewRelease != nullptr;
}

int EngineBridge::previewSharedSupported()
{
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_previewSupported == nullptr)
        return FERROUS_E_UNSUPPORTED;
    return m_previewSupported(m_engine);
}

int EngineBridge::previewSharedEnable(quint32 width, quint32 height, quint32 format)
{
    return previewSharedEnableFor(PreviewPaneRing, width, height, format);
}

int EngineBridge::previewSharedDisable()
{
    return previewSharedDisableFor(PreviewPaneRing);
}

int EngineBridge::enableProgramRingLocked(quint32 width, quint32 height, quint32 format,
                                          quint32 consumers)
{
    if (m_engine == nullptr || m_previewEnable == nullptr)
        return FERROUS_E_UNSUPPORTED;
    FerrousSharedPreviewConfig config{};
    config.struct_size = sizeof(FerrousSharedPreviewConfig);
    config.width = width;
    config.height = height;
    config.format = format;
    // The ring publishes every frame by default (0 = the engine default). A 30 fps preview ring is a
    // known lever for the single-PC case, but its measured saving could not be separated from window
    // occlusion on the test machine, and it changes preview smoothness - so it stays opt-in until it
    // is measured with the pane genuinely painting. FERROUS_PREVIEW_RING_FPS=<n> sets the rate.
    static const quint32 ringFps = [] {
        bool ok = false;
        const uint parsed = qEnvironmentVariableIntValue("FERROUS_PREVIEW_RING_FPS", &ok);
        return (ok && parsed <= 240) ? quint32(parsed) : quint32(0);
    }();
    config.max_fps = ringFps;
    // One fence (and one lease) per concurrent consumer. The engine reshapes the generation when
    // this changes; every holder re-opens the new generation by id.
    const quint32 clamped = std::clamp(consumers, quint32(1), kMaxConsumers);
    config.consumers = clamped;
    const qint32 code = m_previewEnable(m_engine, &config);
    if (code == FERROUS_OK || code == FERROUS_E_AGAIN) {
        m_programRingShape.width = width;
        m_programRingShape.height = height;
        m_programRingShape.format = format;
        m_programRingShape.consumers = clamped;
        m_programRingShape.valid = true;
        // Evidence for the consumer arithmetic: one line per shape, not per retry (the enable is
        // idempotent and the stall recovery can call it several times a second).
        if (m_programRingLoggedConsumers != clamped) {
            m_programRingLoggedConsumers = clamped;
            const QString size = (width == 0 || height == 0)
                                     ? QStringLiteral("compositor canvas")
                                     : QStringLiteral("%1x%2").arg(width).arg(height);
            qInfo().noquote() << "[engine-preview] program ring" << size
                              << "BGRA8 | consumers" << clamped << "| max_fps"
                              << (ringFps == 0 ? QStringLiteral("engine default")
                                               : QString::number(ringFps));
        }
    }
    return code;
}

quint32 EngineBridge::ringConsumersFor(ProgramRingOwner owner, quint32 asked)
{
    // The Preview pane's own requirement is a floor rather than a value it passes: its enable call
    // lives in EnginePreviewSource, which has no lease of its own to count, while the pane holds a
    // painting lease and a prefetched one at the same time (textureitem.cpp
    // `acquireEngineFrame`).
    //
    // The multiview grid is the opposite case and must not inherit that floor: the whole dock
    // draws one texture with N quads from ONE lease taken in the scene-graph sync and closed by
    // that frame's afterFrameEnd, so its requirement is exactly one. (A second floor here would
    // take a fence a projector needs and change nothing about the grid.)
    quint32 floor = 1u;
    if (owner == PreviewPaneRing)
        floor = kPreviewPaneConsumers;
    else if (owner == MultiviewRing)
        floor = kMultiviewConsumers;
    return std::clamp(std::max(asked, floor), quint32(1), kMaxConsumers);
}

int EngineBridge::previewSharedEnableFor(ProgramRingOwner owner, quint32 width, quint32 height,
                                         quint32 format, quint32 consumers)
{
    QMutexLocker lock(&m_engineMutex);
    const unsigned bit = 1u << unsigned(owner);
    // Another shell consumer already wants this ring: it is already on (or being requested by
    // that owner), so this one joins rather than re-enabling and publishing a new generation.
    const bool others = (m_programRingOwners & ~bit) != 0;
    m_programRingOwners |= bit;
    const quint32 ask = ringConsumersFor(owner, consumers);
    m_programRingAsks[unsigned(owner)] = ask;
    // The fence count is a property of the ring, and each owner's ask is only *its own* peak lease
    // count. With a third owner (the multiview grid) the old max(ask) rule can no longer express
    // the ring's requirement: the pane asks 2 and the grid asks 1, and a two-fence generation
    // answers the third acquire FERROUS_E_AGAIN for as long as both draw. The ring is therefore
    // sized to the *sum* of what the owners currently on it need, and never below what the live
    // generation already serves (an owner that left does not shrink it under the ones that stay:
    // reshaping on every close would rebuild the generation for those windows). Sum + floor is
    // idempotent - reopening the grid asks for the same three fences, it does not ratchet up -
    // and nothing here can ever shrink the count, so a join cannot revoke another owner's fence.
    quint32 wanted = 0;
    for (unsigned index = 0; index < kProgramRingOwnerCount; ++index) {
        if (m_programRingOwners & (1u << index))
            wanted += m_programRingAsks[index];
    }
    wanted = std::max(ask, wanted);
    if (m_programRingShape.valid)
        wanted = std::max(wanted, m_programRingShape.consumers);
    wanted = std::clamp(wanted, quint32(1), kMaxConsumers);
    if (others) {
        // Join when the live generation already serves enough leases and the shape matches. A
        // larger consumer count is the one join that has to reshape: the engine rebuilds the
        // generation, and every holder re-opens it by id.
        const ProgramRingShape &shape = m_programRingShape;
        if (shape.valid && shape.width == width && shape.height == height
            && shape.format == format && shape.consumers >= wanted) {
            updateExposurePollLocked();
            return FERROUS_OK;
        }
    }
    // Idempotent when the shape is unchanged: the engine compares the config and returns without
    // touching the generation (ferrous-engine `set_shared_target`), so the retry path is free.
    const int code = enableProgramRingLocked(width, height, format, wanted);
    if (code == FERROUS_E_UNSUPPORTED || code == FERROUS_E_INVALID) {
        // A definitive refusal must not leave this owner looking satisfied to the next one.
        m_programRingOwners &= ~bit;
    }
    updateExposurePollLocked();
    return code;
}

int EngineBridge::previewSharedDisableFor(ProgramRingOwner owner)
{
    QMutexLocker lock(&m_engineMutex);
    m_programRingOwners &= ~(1u << unsigned(owner));
    m_programRingAsks[unsigned(owner)] = 0;
    if (m_programRingOwners != 0) {
        // Another shell consumer still draws this ring.
        updateExposurePollLocked();
        return FERROUS_OK;
    }
    m_programRingShape = ProgramRingShape{};
    updateExposurePollLocked();
    if (m_engine == nullptr || m_previewDisable == nullptr)
        return FERROUS_E_UNSUPPORTED;
    return m_previewDisable(m_engine);
}

int EngineBridge::previewSharedReRequestFor(ProgramRingOwner owner, quint32 width, quint32 height,
                                            quint32 format, quint32 consumers)
{
    QMutexLocker lock(&m_engineMutex);
    m_programRingOwners |= 1u << unsigned(owner);
    if (m_engine == nullptr || m_previewDisable == nullptr) {
        updateExposurePollLocked();
        return FERROUS_E_UNSUPPORTED;
    }
    // A recovery rebuilds the generation for every owner, so it must not shrink the fence set
    // under the ones that are still drawing: the multiview grid holds its own lease beside the
    // pane's two, and the pane's 4 s stall recovery asks for its own two - reshaping a three-fence
    // ring down to two would leave the grid's next acquire FERROUS_E_AGAIN on every frame. The
    // ask is the owner's own requirement, the shape is the sum of the owners on the ring, floored
    // at what the live generation already serves.
    const quint32 ask = ringConsumersFor(owner, consumers);
    m_programRingAsks[unsigned(owner)] = ask;
    quint32 wanted = 0;
    for (unsigned index = 0; index < kProgramRingOwnerCount; ++index) {
        if (m_programRingOwners & (1u << index))
            wanted += m_programRingAsks[index];
    }
    wanted = std::max(ask, wanted);
    if (m_programRingShape.valid)
        wanted = std::max(wanted, m_programRingShape.consumers);
    wanted = std::clamp(wanted, quint32(1), kMaxConsumers);
    // A generation a consumer still holds lives until it releases; the render thread builds the
    // next one on its next frame, and every window re-opens it by generation.
    const qint32 disabled = m_previewDisable(m_engine);
    if (disabled != FERROUS_OK && disabled != FERROUS_E_NOT_RUNNING)
        qInfo().noquote() << "[engine-preview] re-request: disable ->"
                          << codeName(disabled);
    const int code = enableProgramRingLocked(width, height, format, wanted);
    updateExposurePollLocked();
    return code;
}

bool EngineBridge::programRingWanted()
{
    QMutexLocker lock(&m_engineMutex);
    return m_programRingOwners != 0;
}

int EngineBridge::programRingOwnerCount()
{
    QMutexLocker lock(&m_engineMutex);
    int count = 0;
    for (unsigned bits = m_programRingOwners; bits != 0; bits &= bits - 1u)
        ++count;
    return count;
}

// ---- Multiview grid ownership (T0, docs/wip/perf/MULTIVIEW-DESIGN.md §4.1) -------------------

int EngineBridge::previewSharedEnableMultiview()
{
    // The generic join above is the whole implementation: the MultiviewRing bit, its one-lease
    // requirement (ringConsumersFor), and the "a join adds, never lowers" arithmetic. The shape is
    // requested at 0x0 (the compositor's canvas, as the projector does) and BGRA8, because that is
    // the target the program is already publishing.
    return previewSharedEnableFor(MultiviewRing, 0, 0, FERROUS_PREVIEW_FORMAT_BGRA8,
                                  kMultiviewConsumers);
}

int EngineBridge::previewSharedDisableMultiview()
{
    // Withdraws only this owner's interest. If the Preview dock or a projector still wants the
    // ring, the engine keeps publishing and nothing about their picture changes.
    return previewSharedDisableFor(MultiviewRing);
}

QObject *EngineBridge::createMultiviewGridItem(QObject *parent)
{
    auto *host = qobject_cast<QQuickItem *>(parent);
    if (host == nullptr)
        return nullptr;
    auto *item = new MultiviewTextureItem(this, host);
    // The dock's canvas is the grid's whole surface: the item tracks it instead of QML binding
    // anchors onto an object the QML engine did not instantiate.
    item->setSize(host->size());
    QObject::connect(host, &QQuickItem::widthChanged, item,
                     [item, host] { item->setWidth(host->width()); });
    QObject::connect(host, &QQuickItem::heightChanged, item,
                     [item, host] { item->setHeight(host->height()); });
    // Above the tile cards, below the QML overlays (borders, labels, badges, safe guides), which
    // the panel keeps in its own delegates.
    item->setZ(1.0);
    item->setAcceptedMouseButtons(Qt::NoButton);
    return item;
}

// ---- Filters A/B preview target ownership (FILTERS-AB §5 step 6) ------------------------------

int EngineBridge::enableFilterPreviewTargetLocked()
{
    if (m_engine == nullptr || m_previewEnableTarget == nullptr)
        return FERROUS_E_UNSUPPORTED;
    // 0x0 are hints: the ring is allocated at the compositor canvas size of the target's renderer
    // (the program canvas) and the real size comes back from acquire. BGRA8 is what the A/B
    // composer publishes (it is the program compositor's side render).
    FerrousSharedPreviewConfig config{};
    config.struct_size = sizeof(FerrousSharedPreviewConfig);
    config.width = 0;
    config.height = 0;
    config.format = FERROUS_PREVIEW_FORMAT_BGRA8;
    // FILTERS-AB §5 step 6: the comparison publishes at the pane's 30 fps, not the program rate.
    // FERROUS_FILTER_PREVIEW_RING_FPS is the measurement lever, read the same way the other ring
    // rates are.
    static const quint32 ringFps = [] {
        bool ok = false;
        const uint parsed = qEnvironmentVariableIntValue("FERROUS_FILTER_PREVIEW_RING_FPS", &ok);
        return (ok && parsed > 0 && parsed <= 240) ? quint32(parsed) : quint32(30);
    }();
    config.max_fps = ringFps;
    // One fence: the A/B item takes its lease inside the sync and closes it in that frame's
    // afterFrameEnd, so no second lease can be open beside it (EngineBridge::kFilterPreviewConsumers).
    config.consumers = std::clamp(kFilterPreviewConsumers, quint32(1), kMaxConsumers);
    const QByteArray name = QStringLiteral("preview").toUtf8();
    return m_previewEnableTarget(m_engine, name.constData(), &config);
}

int EngineBridge::disableFilterPreviewTargetLocked()
{
    if (m_engine == nullptr || m_previewDisableTarget == nullptr)
        return FERROUS_E_UNSUPPORTED;
    const QByteArray name = QStringLiteral("preview").toUtf8();
    return m_previewDisableTarget(m_engine, name.constData());
}

int EngineBridge::previewSharedEnableFilterPreview()
{
    QMutexLocker lock(&m_engineMutex);
    m_filterPreviewOwners |= 1u << unsigned(FilterAbPane);
    // The owner bit is the request; while the shell's window cannot show the picture the request is
    // recorded but the engine target stays off (the exposure transition re-enables it). Returning
    // OK keeps the item from retrying the enable every tick.
    if (!m_previewExposed) {
        m_filterPreviewOccluded = true;
        updateExposurePollLocked();
        return FERROUS_OK;
    }
    m_filterPreviewOccluded = false;
    const qint32 code = enableFilterPreviewTargetLocked();
    if (code == FERROUS_E_UNSUPPORTED || code == FERROUS_E_INVALID || code == FERROUS_E_NOT_RUNNING)
        m_filterPreviewOwners &= ~(1u << unsigned(FilterAbPane));
    updateExposurePollLocked();
    return code;
}

int EngineBridge::previewSharedDisableFilterPreview()
{
    QMutexLocker lock(&m_engineMutex);
    m_filterPreviewOwners &= ~(1u << unsigned(FilterAbPane));
    // Studio mode's Preview dock is the target's other shell owner and keeps its own bookkeeping;
    // when it still wants the ring it re-enables it from its own tick. Disabling here when this
    // registry is empty is what makes "close the pane, free the ring" true for the common case.
    if (m_filterPreviewOwners != 0) {
        updateExposurePollLocked();
        return FERROUS_OK;
    }
    m_filterPreviewOccluded = false;
    const qint32 code = disableFilterPreviewTargetLocked();
    updateExposurePollLocked();
    return code;
}

void EngineBridge::withdrawFilterPreviewForOcclusion()
{
    QMutexLocker lock(&m_engineMutex);
    if (m_filterPreviewOwners == 0 || m_filterPreviewOccluded)
        return;
    // The owner bit stays: the A/B pane still wants the comparison, it just cannot be shown. On the
    // transition the same shape is re-enabled, so the item's own state and cadence are untouched.
    m_filterPreviewOccluded = true;
    const qint32 code = disableFilterPreviewTargetLocked();
    if (code != FERROUS_OK && code != FERROUS_E_NOT_RUNNING)
        qInfo().noquote() << "[occlusion] filter preview withdraw ->" << codeName(code);
}

void EngineBridge::restoreFilterPreviewForExposure()
{
    QMutexLocker lock(&m_engineMutex);
    if (!m_filterPreviewOccluded)
        return;
    m_filterPreviewOccluded = false;
    if (m_filterPreviewOwners == 0)
        return;
    const qint32 code = enableFilterPreviewTargetLocked();
    if (code != FERROUS_OK && code != FERROUS_E_AGAIN && code != FERROUS_E_BUSY)
        qInfo().noquote() << "[occlusion] filter preview re-request ->" << codeName(code);
}


int EngineBridge::filterPreviewRingOwnerCount()
{
    QMutexLocker lock(&m_engineMutex);
    int count = 0;
    for (unsigned bits = m_filterPreviewOwners; bits != 0; bits &= bits - 1u)
        ++count;
    return count;
}

QObject *EngineBridge::createFilterPreviewItem(QObject *parent)
{
    auto *host = qobject_cast<QQuickItem *>(parent);
    if (host == nullptr)
        return nullptr;
    auto *item = new FilterPreviewItem(this, host);
    // The A/B frame is the picture's whole surface: the item tracks it instead of QML binding
    // anchors onto an object the QML engine did not instantiate (the multiview grid's rule).
    item->setSize(host->size());
    QObject::connect(host, &QQuickItem::widthChanged, item,
                     [item, host] { item->setWidth(host->width()); });
    QObject::connect(host, &QQuickItem::heightChanged, item,
                     [item, host] { item->setHeight(host->height()); });
    // Behind the frame's caption and status line, which the panel keeps in QML above it.
    item->setZ(-1.0);
    item->setAcceptedMouseButtons(Qt::NoButton);
    return item;
}

int EngineBridge::previewSetConfig(bool main, bool vertical, quint32 widthPx,
                                   quint32 verticalWidthPx, quint32 maxFps)
{
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_previewSetConfig == nullptr)
        return FERROUS_E_UNSUPPORTED;
    FerrousPreviewConfig config{};
    config.struct_size = sizeof(FerrousPreviewConfig);
    // 16:9 hints, only used when a canvas is enabled; the engine rounds the
    // width to 64 px (preview.rs:131-138).
    config.width = 16;
    config.height = 9;
    config.width_px = widthPx;
    config.vertical_width_px = verticalWidthPx;
    config.main = main ? 1 : 0;
    config.vertical = vertical ? 1 : 0;
    config.max_fps = maxFps;
    return m_previewSetConfig(m_engine, &config);
}

int EngineBridge::previewSharedAcquire(FerrousSharedPreview *out)
{
    if (out == nullptr)
        return FERROUS_E_INVALID;
    // reset() holds m_engineMutex while m_destroy joins the render thread; a render-thread
    // acquire must not wait for that mutex or destroy deadlocks.
    if (m_engineDestroying.load(std::memory_order_acquire))
        return FERROUS_E_NOT_RUNNING;
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_previewAcquire == nullptr)
        return FERROUS_E_UNSUPPORTED;
    std::memset(out, 0, sizeof(*out));
    out->struct_size = sizeof(FerrousSharedPreview);
    return m_previewAcquire(m_engine, out);
}

int EngineBridge::previewSharedRelease(quint64 generation)
{
    // See previewSharedAcquire: refused, not queued, while reset() joins the render thread.
    if (m_engineDestroying.load(std::memory_order_acquire))
        return FERROUS_E_NOT_RUNNING;
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_previewRelease == nullptr)
        return FERROUS_E_UNSUPPORTED;
    return m_previewRelease(m_engine, generation);
}

int EngineBridge::previewSharedReleaseBounded(quint64 generation, int timeoutMs)
{
    // Same contract as previewSharedRelease, with the one difference the GUI tick needs: it gives
    // up on the mutex instead of waiting for it. Nothing is called into the engine on a busy answer.
    if (m_engineDestroying.load(std::memory_order_acquire))
        return FERROUS_E_NOT_RUNNING;
    if (!m_engineMutex.tryLock(timeoutMs))
        return FERROUS_E_BUSY;
    const qint32 code = (m_engine == nullptr || m_previewRelease == nullptr)
                            ? FERROUS_E_UNSUPPORTED
                            : m_previewRelease(m_engine, generation);
    m_engineMutex.unlock();
    return code;
}

bool EngineBridge::previewSharedTargetResolved() const
{
    return previewSharedResolved() && m_previewEnableTarget != nullptr
        && m_previewDisableTarget != nullptr && m_previewAcquireTarget != nullptr;
}

int EngineBridge::previewSharedEnableTarget(const QString &target, quint32 width,
                                            quint32 height, quint32 format)
{
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_previewEnableTarget == nullptr)
        return FERROUS_E_UNSUPPORTED;
    const QByteArray name = target.toUtf8();
    if (name.isEmpty() || name.contains('\0'))
        return FERROUS_E_INVALID;
    FerrousSharedPreviewConfig config{};
    config.struct_size = sizeof(FerrousSharedPreviewConfig);
    // 0x0 are hints, not a resize request: the ring is allocated at the target's
    // compositor canvas size and the real size comes back from acquire_target.
    config.width = width;
    config.height = height;
    config.format = format;
    // The vertical pane is an editor view (docs/GPU-BUDGET.md: publish less, not more). It never
    // needs more than the pane's cadence, so the target defaults to 30 fps unless the measurement
    // hook overrides it. 0 = the engine's default for the target.
    static const quint32 ringFps = [] {
        bool ok = false;
        const uint parsed = qEnvironmentVariableIntValue("FERROUS_VERTICAL_RING_FPS", &ok);
        return (ok && parsed <= 240) ? quint32(parsed) : quint32(30);
    }();
    config.max_fps = ringFps;
    // One lease per target: the studio and vertical items acquire inside their paint and hold the
    // lease only until that frame's afterFrameEnd, so there is never a second concurrent lease to
    // give a fence to (docs/wip/perf/PREVIEW-CADENCE-ATTEMPT.md: a prefetch lease on a
    // one-consumer ring starves every later acquire of the generation). They stay single-lease
    // until those rings are raised and their slot caches are keyed by consumer index.
    config.consumers = 1;
    return m_previewEnableTarget(m_engine, name.constData(), &config);
}

int EngineBridge::previewSharedDisableTarget(const QString &target)
{
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_previewDisableTarget == nullptr)
        return FERROUS_E_UNSUPPORTED;
    const QByteArray name = target.toUtf8();
    if (name.isEmpty() || name.contains('\0'))
        return FERROUS_E_INVALID;
    return m_previewDisableTarget(m_engine, name.constData());
}

int EngineBridge::previewSharedAcquireTarget(const QString &target, FerrousSharedPreview *out)
{
    if (out == nullptr)
        return FERROUS_E_INVALID;
    // Render-thread call (studio/vertical panes). reset() detaches the handle under the mutex and
    // joins outside it, so this never waits on a teardown; the guard is belt-and-braces.
    if (m_engineDestroying.load(std::memory_order_acquire))
        return FERROUS_E_NOT_RUNNING;
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_previewAcquireTarget == nullptr)
        return FERROUS_E_UNSUPPORTED;
    const QByteArray name = target.toUtf8();
    if (name.isEmpty() || name.contains('\0'))
        return FERROUS_E_INVALID;
    std::memset(out, 0, sizeof(*out));
    out->struct_size = sizeof(FerrousSharedPreview);
    return m_previewAcquireTarget(m_engine, name.constData(), out);
}

// ------------------------------------------------------------------ studio mode

bool EngineBridge::studioFfiAvailable() const
{
    return m_library != nullptr && m_stringFree != nullptr && m_studioStateJson != nullptr
        && m_studioSetEnabled != nullptr && m_sceneSetPreview != nullptr
        && m_studioTrigger != nullptr;
}

qint32 EngineBridge::studioStateJson(QString *json)
{
    if (json != nullptr)
        json->clear();
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_studioStateJson == nullptr || m_stringFree == nullptr)
        return FERROUS_E_NOT_RUNNING;
    char *raw = nullptr;
    const qint32 code = m_studioStateJson(m_engine, &raw);
    if (code == FERROUS_OK && raw != nullptr && json != nullptr)
        *json = QString::fromUtf8(raw);
    if (raw != nullptr)
        m_stringFree(raw);
    return code;
}

qint32 EngineBridge::studioSetEnabled(bool enabled)
{
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_studioSetEnabled == nullptr)
        return FERROUS_E_UNSUPPORTED;
    // The engine refuses `1` with FERROUS_E_UNSUPPORTED while `available` is false (a CPU
    // compositor); StudioBridge checks `available` first so the refusal is never a UI surprise.
    return m_studioSetEnabled(m_engine, static_cast<quint8>(enabled ? 1 : 0));
}

qint32 EngineBridge::sceneSetPreview(const QString &name)
{
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_sceneSetPreview == nullptr)
        return FERROUS_E_UNSUPPORTED;
    const QByteArray bytes = name.toUtf8();
    if (bytes.isEmpty() || bytes.contains('\0'))
        return FERROUS_E_INVALID;
    return m_sceneSetPreview(m_engine, bytes.constData());
}

qint32 EngineBridge::studioTrigger()
{
    QMutexLocker lock(&m_engineMutex);
    if (m_engine == nullptr || m_studioTrigger == nullptr)
        return FERROUS_E_UNSUPPORTED;
    return m_studioTrigger(m_engine);
}
