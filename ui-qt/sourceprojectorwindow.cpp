#include "sourceprojectorwindow.h"

#include "enginebridge.h"

#include "ferrous.h"

#include <QDebug>
#include <QGuiApplication>
#include <QLibrary>
#include <QQmlComponent>
#include <QQmlContext>
#include <QQmlEngine>
#include <QQuickWindow>
#include <QScreen>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QVariant>

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <utility>
#include <vector>

namespace {

qint64 steadyNowMs()
{
    using namespace std::chrono;
    return duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count();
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

// The projector cadence. The engine composes a watched item at ~30 fps (33 ms, hard-coded in
// ferrous-engine's compositor loop), so asking faster only re-reads the same serial.
int sourceProjectorFps()
{
    static const int fps = [] {
        bool ok = false;
        const int parsed = qEnvironmentVariableIntValue("FERROUS_SOURCE_PROJECTOR_FPS", &ok);
        return (ok && parsed >= 1 && parsed <= 120) ? parsed : 30;
    }();
    return fps;
}

bool screenExists(const QString &name)
{
    if (name.isEmpty())
        return true;
    const QList<QScreen *> screens = QGuiApplication::screens();
    for (const QScreen *screen : screens) {
        if (screen != nullptr && screen->name() == name)
            return true;
    }
    return false;
}

} // namespace

// ---------------------------------------------------------------------------
// SourceProjectorController
// ---------------------------------------------------------------------------

SourceProjectorController::SourceProjectorController(QObject *parent)
    : QObject(parent)
{
    m_pollTimer.setInterval(250);
    connect(&m_pollTimer, &QTimer::timeout, this, &SourceProjectorController::poll);
    m_pollTimer.start();
}

SourceProjectorController::~SourceProjectorController()
{
    // The watch belongs to this shell: dropping the window without clearing it would leave the
    // render thread composing one item for nobody until the process exits.
    releaseWatch();
    destroyWindow();
}

QObject *SourceProjectorController::engineObject() const
{
    return m_bridge;
}

void SourceProjectorController::setEngineObject(QObject *engine)
{
    auto *bridge = qobject_cast<EngineBridge *>(engine);
    if (m_bridge == bridge)
        return;
    m_bridge = bridge;
    // A different engine library means a different set of exports.
    m_resolveTried = false;
    emit engineChanged();
    updateStates();
    emit stateChanged();
}

bool SourceProjectorController::active() const
{
    return !m_window.isNull();
}

void SourceProjectorController::setWindowFactory(QObject *component)
{
    if (m_factory == component)
        return;
    m_factory = component;
    qInfo().noquote() << "[sourceprojector] window factory"
                      << (m_factory.isNull() ? QStringLiteral("<none>")
                                             : QStringLiteral("registered"));
}

FerrousEngine *SourceProjectorController::engineHandle() const
{
    // The raw handle is the same one MixerBridge uses for its two unwrapped exports. Every call in
    // this file is on the GUI thread, which is also where probe()/reset() run, so the pointer
    // cannot be freed between the null check and the call.
    if (m_bridge == nullptr || !m_bridge->loaded() || !m_bridge->running())
        return nullptr;
    return m_bridge->audioHandle();
}

void SourceProjectorController::resolveFfi()
{
    if (m_resolveTried || m_bridge == nullptr)
        return;
    if (!m_bridge->loaded())
        return;
    const QString path = m_bridge->libraryPath();
    if (path.isEmpty())
        return;
    // The engine DLL is loaded with PreventUnloadHint; reopening the same path only bumps its
    // refcount, the same way MixerBridge resolves its two audio exports.
    if (m_extraLibrary == nullptr) {
        auto *library = new QLibrary(path, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        m_extraLibrary = library;
    }
    m_libraryPath = path;
    m_watchSource = reinterpret_cast<WatchSourceFn>(
        m_extraLibrary->resolve("ferrous_engine_watch_source"));
    m_sourceView = reinterpret_cast<SourceViewFn>(
        m_extraLibrary->resolve("ferrous_engine_source_view"));
    m_resolveTried = true;
    qInfo().noquote() << "[sourceprojector] FFI watch_source:"
                      << (m_watchSource != nullptr ? "present" : "missing")
                      << "| source_view:" << (m_sourceView != nullptr ? "present" : "missing");
    updateStates();
    emit stateChanged();
}

bool SourceProjectorController::issueWatch(bool clear)
{
    resolveFfi();
    FerrousEngine *handle = engineHandle();
    if (handle == nullptr || m_watchSource == nullptr)
        return false;
    const qint32 code = m_watchSource(handle, clear ? 0 : quint64(m_sourceId));
    m_watchCode = code;
    if (code == FERROUS_OK) {
        m_watchIssued = !clear;
        m_watchPending = false;
        return true;
    }
    qInfo().noquote() << "[sourceprojector] watch_source(" << (clear ? 0 : m_sourceId)
                      << ") ->" << codeText(code);
    return false;
}

void SourceProjectorController::releaseWatch()
{
    if (!m_watchIssued)
        return;
    m_watchIssued = false;
    m_watchPending = false;
    if (engineHandle() != nullptr && m_watchSource != nullptr) {
        const qint32 code = m_watchSource(engineHandle(), 0);
        if (code != FERROUS_OK && code != FERROUS_E_NOT_RUNNING) {
            qInfo().noquote() << "[sourceprojector] watch_source(0) ->" << codeText(code);
        }
    }
    qInfo().noquote() << "[sourceprojector] watch cleared | source" << m_sourceId;
}

void SourceProjectorController::destroyWindow()
{
    if (m_window.isNull())
        return;
    QPointer<QObject> window = m_window;
    m_window = nullptr;
    window->disconnect(this);
    delete window.data();
}

QString SourceProjectorController::openRefusal(qulonglong sourceId)
{
    if (sourceId == 0)
        return QStringLiteral("choose a source first: a projector shows one scene item");
    if (m_bridge == nullptr)
        return QStringLiteral("the engine bridge is not connected");
    if (!m_bridge->loaded())
        return QStringLiteral("the engine library is not loaded");
    if (m_factory.isNull())
        return QStringLiteral("the multiview panel is not loaded, so the projector window has no "
                              "component to build");
    resolveFfi();
    if (m_watchSource == nullptr || m_sourceView == nullptr)
        return QStringLiteral("this ferrous_ffi.dll predates the source projector calls "
                              "(ferrous_engine_watch_source / ferrous_engine_source_view)");
    return QString();
}

bool SourceProjectorController::open(qulonglong sourceId, const QString &name,
                                     const QString &screenName, bool fullscreen, int x, int y,
                                     int width, int height)
{
    const QString refusal = openRefusal(sourceId);
    if (!refusal.isEmpty()) {
        // Kept until the next successful open/close, so the panel row can show why nothing
        // happened instead of a button that appears to do nothing.
        m_notice = refusal;
        qInfo().noquote() << "[sourceprojector] open refused |" << refusal;
        updateStates();
        emit stateChanged();
        return false;
    }

    if (!m_window.isNull()) {
        if (m_sourceId == sourceId) {
            // Same item: bring the window back instead of re-issuing the same watch.
            auto *window = qobject_cast<QQuickWindow *>(m_window.data());
            if (window != nullptr) {
                window->show();
                window->raise();
                window->requestActivate();
            }
            emit stateChanged();
            return true;
        }
        // The engine watches one item at a time: the new source replaces the old one in the
        // window that already exists, and the panel says so instead of showing two pictures.
        const QString previous = m_sourceName.isEmpty()
                                     ? QStringLiteral("the previous source")
                                     : m_sourceName;
        m_notice = QStringLiteral("%1 replaced %2: the engine composes one watched source at a "
                                  "time.")
                       .arg(name.isEmpty() ? QStringLiteral("source %1").arg(sourceId) : name,
                            previous);
        qInfo().noquote() << "[sourceprojector] replacing" << previous << "with"
                          << (name.isEmpty() ? QString::number(sourceId) : name);
        m_sourceId = sourceId;
        m_sourceName = name;
        m_sourceSize.clear();
        m_width = 0;
        m_height = 0;
        m_lastFrameMs = 0;
        m_watchIssued = false;
        m_watchPending = true;
        if (!issueWatch(false))
            m_watchPending = true;
        if (m_window) {
            m_window->setProperty("sourceName", name);
            if (fullscreen)
                setFullscreen(true);
        }
        updateStates();
        emit stateChanged();
        return true;
    }

    auto *component = qobject_cast<QQmlComponent *>(m_factory.data());
    if (component == nullptr) {
        m_notice = QStringLiteral("the projector window component the panel registered is not a "
                                  "QQmlComponent");
        updateStates();
        emit stateChanged();
        return false;
    }

    m_sourceId = sourceId;
    m_sourceName = name;
    m_screenName = screenName;
    m_screenFound = screenExists(screenName);
    m_notice.clear();
    m_sourceSize.clear();
    m_width = 0;
    m_height = 0;
    m_frames = 0;
    m_fpsFrames = 0;
    m_fps = 0.0;
    m_lastFrameMs = 0;
    m_fullscreen = false;
    m_windowVisible = false;
    m_watchIssued = false;
    m_watchPending = true;
    // The panel's rect places the first window; a window the user has moved keeps its place for
    // the rest of the session (noteWindowGeometry), so reopening does not snap back to the default.
    if (!(m_geometryW >= 160 && m_geometryH >= 90)) {
        m_geometryX = x;
        m_geometryY = y;
        m_geometryW = std::max(160, width > 0 ? width : 960);
        m_geometryH = std::max(90, height > 0 ? height : 540);
    }
    QQmlContext *context = component->creationContext();
    if (context == nullptr)
        context = qmlContext(m_factory.data());
    QObject *window = component->beginCreate(context);
    if (window == nullptr) {
        m_notice = QStringLiteral("the source projector window could not be created: %1")
                       .arg(component->errorString());
        qWarning().noquote() << "[sourceprojector]" << m_notice;
        issueWatch(true);
        updateStates();
        emit stateChanged();
        return false;
    }
    // The controller owns the window so a closed Multiview dock cannot take the projector with
    // it, and every property is set before completeCreate() runs Component.onCompleted (which
    // places the window before the first show).
    QQmlEngine::setObjectOwnership(window, QQmlEngine::CppOwnership);
    window->setProperty("controller", QVariant::fromValue(static_cast<QObject *>(this)));
    window->setProperty("sourceName", name);
    window->setProperty("screenName", screenName);
    window->setProperty("wantFullscreen", false);
    window->setProperty("placementX", m_geometryX);
    window->setProperty("placementY", m_geometryY);
    window->setProperty("placementWidth", m_geometryW);
    window->setProperty("placementHeight", m_geometryH);
    component->completeCreate();
    if (component->isError()) {
        m_notice = QStringLiteral("the source projector window could not be created: %1")
                       .arg(component->errorString());
        qWarning().noquote() << "[sourceprojector]" << m_notice;
        delete window;
        issueWatch(true);
        updateStates();
        emit stateChanged();
        return false;
    }

    m_window = window;
    connect(window, &QObject::destroyed, this, [this] {
        m_window = nullptr;
        m_windowVisible = false;
        releaseWatch();
        updateStates();
        emit stateChanged();
    });

    if (!issueWatch(false)) {
        // The engine is starting or applying settings: the 250 ms tick retries.
        m_watchPending = true;
    }
    if (fullscreen)
        setFullscreen(true);

    qInfo().noquote() << "[sourceprojector] opened | source" << m_sourceId
                      << (name.isEmpty() ? QString() : name) << "|" << m_geometryW << "x"
                      << m_geometryH << "at" << m_geometryX << m_geometryY << "| display"
                      << (screenName.isEmpty() ? "default" : screenName) << "| watch"
                      << codeText(m_watchCode);
    updateStates();
    emit stateChanged();
    emit windowChanged();
    return true;
}

void SourceProjectorController::close()
{
    releaseWatch();
    if (m_window.isNull()) {
        updateStates();
        emit stateChanged();
        return;
    }
    qInfo().noquote() << "[sourceprojector] closing | source" << m_sourceId << m_sourceName;
    QPointer<QObject> window = m_window;
    m_window = nullptr;
    m_windowVisible = false;
    m_notice.clear();
    window->disconnect(this);
    window->setProperty("visible", false);
    window->deleteLater();
    m_live = false;
    updateStates();
    emit stateChanged();
    emit windowChanged();
}

void SourceProjectorController::setFullscreen(bool on)
{
    if (m_window.isNull())
        return;
    if (on == m_fullscreen)
        return;
    if (on && !m_screenName.isEmpty() && !screenExists(m_screenName)) {
        // A configured display that has gone away never silently fullscreens another one
        // (docs/DESIGN-PROJECTOR.md §4.1).
        m_notice = QStringLiteral("the display %1 is gone; the projector stays windowed on the "
                                  "default screen.")
                       .arg(m_screenName);
        qWarning().noquote() << "[sourceprojector]" << m_notice;
        updateStates();
        emit stateChanged();
        return;
    }
    m_fullscreen = on;
    m_window->setProperty("wantFullscreen", on);
    updateStates();
    emit stateChanged();
}

void SourceProjectorController::toggleFullscreen()
{
    setFullscreen(!m_fullscreen);
}

void SourceProjectorController::noteWindowVisible(bool visible)
{
    if (m_windowVisible == visible)
        return;
    m_windowVisible = visible;
    if (visible) {
        // The engine's watch has no visibility gate of its own: it composes the item at ~30 fps
        // for as long as it is set. A hidden window therefore drops the watch and a shown one
        // re-issues it, so "idle stays idle" holds for a minimised projector too.
        m_watchPending = true;
        if (!issueWatch(false))
            m_watchPending = true;
    } else {
        releaseWatch();
        m_live = false;
    }
    updateStates();
    emit stateChanged();
}

void SourceProjectorController::noteWindowScreen(const QString &screenName)
{
    if (m_screenName == screenName)
        return;
    m_screenName = screenName;
    m_screenFound = screenExists(screenName);
    updateStates();
    emit stateChanged();
}

void SourceProjectorController::noteWindowGeometry(int x, int y, int width, int height)
{
    m_geometryX = x;
    m_geometryY = y;
    m_geometryW = width;
    m_geometryH = height;
}

qint32 SourceProjectorController::copyFrame(QImage *target, quint64 *serial)
{
    if (target == nullptr || serial == nullptr)
        return FERROUS_E_INVALID;
    if (!m_watchIssued || m_sourceId == 0)
        return FERROUS_E_AGAIN;
    resolveFfi();
    if (m_sourceView == nullptr)
        return FERROUS_E_UNSUPPORTED;
    FerrousEngine *handle = engineHandle();
    if (handle == nullptr)
        return FERROUS_E_NOT_RUNNING;

    // One call per tick in the steady state: the picture is copied straight into the QImage the
    // item already owns. A size change (or the very first frame) answers FERROUS_E_INVALID/AGAIN
    // with the new size, the buffer is resized once and the next tick copies.
    quint32 width = 0;
    quint32 height = 0;
    quint32 written = 0;
    quint64 newest = *serial;
    if (!target->isNull() && target->format() == QImage::Format_RGBA8888
        && target->sizeInBytes() > 0 && target->sizeInBytes() <= qsizetype(UINT32_MAX)) {
        const qint32 code = m_sourceView(handle, &width, &height, &newest, target->bits(),
                                         quint32(target->sizeInBytes()), &written);
        m_lastCopyCode = code;
        if (code == FERROUS_OK) {
            *serial = newest;
            m_width = width;
            m_height = height;
            if (target->size() != QSize(int(width), int(height))) {
                // The item changed size since the last frame: the copy filled the top-left of a
                // larger buffer, so the picture is dropped and the exact buffer is built below.
                *target = QImage(int(width), int(height), QImage::Format_RGBA8888);
                *serial = 0;
                return FERROUS_E_AGAIN;
            }
            ++m_frames;
            m_lastFrameMs = steadyNowMs();
            return FERROUS_OK;
        }
        if (code != FERROUS_E_INVALID)
            return code;
    }

    // Ask for the size without a buffer (out = NULL, capacity = 0).
    quint32 neededW = 0;
    quint32 neededH = 0;
    quint64 frameSerial = 0;
    quint32 none = 0;
    const qint32 code = m_sourceView(handle, &neededW, &neededH, &frameSerial, nullptr, 0, &none);
    m_lastCopyCode = code;
    if (code == FERROUS_OK && neededW > 0 && neededH > 0) {
        const qsizetype bytes = qsizetype(neededW) * qsizetype(neededH) * 4;
        if (bytes > 0 && bytes <= qsizetype(UINT32_MAX)
            && (target->size() != QSize(int(neededW), int(neededH))
                || target->format() != QImage::Format_RGBA8888)) {
            QImage next(int(neededW), int(neededH), QImage::Format_RGBA8888);
            if (!next.isNull()) {
                *target = std::move(next);
                // The new buffer holds nothing: let the next tick copy the frame into it.
                *serial = 0;
                m_width = neededW;
                m_height = neededH;
            }
        }
    }
    return code == FERROUS_OK ? FERROUS_E_AGAIN : code;
}

void SourceProjectorController::poll()
{
    if (m_bridge == nullptr)
        return;

    // A re-probe can load a different DLL: the resolved entry points belong to the old one.
    if (m_resolveTried && m_bridge->libraryPath() != m_libraryPath)
        m_resolveTried = false;

    const quint64 engineEpoch = m_bridge->engineEpoch();
    if (engineEpoch != m_engineEpoch) {
        const bool first = m_engineEpoch == 0;
        m_engineEpoch = engineEpoch;
        if (!first) {
            // A new engine has no watch: re-arm on the source that is open, if any.
            m_watchIssued = false;
            m_watchPending = !m_window.isNull();
            m_lastFrameMs = 0;
            m_width = 0;
            m_height = 0;
            m_fpsFrames = m_frames;
            qInfo().noquote() << "[sourceprojector] engine epoch ->" << engineEpoch
                              << "(re-issuing the watch)";
        }
    }

    if (!m_window.isNull() && m_watchPending && m_windowVisible && engineHandle() != nullptr)
        issueWatch(false);

    updateStates();
}

void SourceProjectorController::updateStates()
{
    const qint64 now = steadyNowMs();

    // 1 Hz frame rate from the copies the item actually made.
    if (m_fpsMs == 0 || (now - m_fpsMs) >= 1000) {
        const double seconds = m_fpsMs == 0 ? 0.0 : double(now - m_fpsMs) / 1000.0;
        if (seconds > 0.0 && m_frames >= m_fpsFrames)
            m_fps = double(m_frames - m_fpsFrames) / seconds;
        else if (seconds > 0.0)
            m_fps = 0.0;
        m_fpsFrames = m_frames;
        m_fpsMs = now;
    }

    const bool fresh = m_lastFrameMs > 0 && (now - m_lastFrameMs) < 2000;
    const bool live = !m_window.isNull() && m_windowVisible && m_watchIssued && fresh;
    if (m_width > 0 && m_height > 0)
        m_sourceSize = QStringLiteral("%1\u00d7%2").arg(m_width).arg(m_height);
    else
        m_sourceSize.clear();

    QString state;
    QString reason;
    if (m_window.isNull()) {
        state = QStringLiteral("closed");
        // A refused open leaves its reason here: a closed projector that refused to open is not
        // silent about it.
        reason = m_notice;
    } else if (m_bridge == nullptr || !m_bridge->loaded()) {
        state = QStringLiteral("no engine");
        reason = QStringLiteral("the engine library is not loaded");
    } else if (!m_bridge->ready()) {
        state = QStringLiteral("engine starting");
        reason = QStringLiteral("waiting for the engine to finish starting");
    } else if (m_watchSource == nullptr || m_sourceView == nullptr) {
        state = QStringLiteral("source projector unavailable");
        reason = QStringLiteral("this ferrous_ffi.dll predates the source projector calls");
    } else if (!m_watchIssued) {
        state = QStringLiteral("waiting for the engine");
        reason = m_watchCode != FERROUS_OK
                     ? QStringLiteral("ferrous_engine_watch_source -> %1").arg(codeText(m_watchCode))
                     : QStringLiteral("the watch request has not been accepted yet");
    } else if (!m_windowVisible) {
        state = QStringLiteral("paused (window hidden)");
        reason = QStringLiteral("the window is not on screen, so the watch is idle and no frame "
                                "is read");
    } else if (!fresh) {
        state = QStringLiteral("waiting for the source picture");
        reason = QStringLiteral("the engine composes the watched item about 30 times a second; no "
                                "picture yet (the item may be hidden, or still starting)");
    } else {
        state = QStringLiteral("live \u00b7 %1 \u00b7 %2 fps")
                    .arg(m_sourceSize.isEmpty() ? QStringLiteral("RGBA8") : m_sourceSize)
                    .arg(m_fps, 0, 'f', 0);
    }

    if (!m_window.isNull() && !m_notice.isEmpty())
        reason = reason.isEmpty() ? m_notice : m_notice + QStringLiteral(" ") + reason;
    if (!m_window.isNull() && !m_screenFound)
        reason = QStringLiteral("the configured display %1 is gone; using the default screen.")
                     .arg(m_screenName)
                 + (reason.isEmpty() ? QString() : QStringLiteral(" ") + reason);

    const bool liveChanged = m_live != live;
    const bool changed = liveChanged || m_state != state || m_reason != reason;
    m_live = live;
    m_state = state;
    m_reason = reason;

    if (changed)
        emit stateChanged();
}

QString SourceProjectorController::report() const
{
    return QStringLiteral("active=%1 source=%2 name=%3 state=%4 live=%5 window_visible=%6 "
                          "watch_issued=%7 watch_pending=%8 watch_code=%9 size=%10x%11 fps=%12 "
                          "frames=%13 last_copy=%14 screen=%15 fullscreen=%16 ffi=%17")
        .arg(active() ? 1 : 0)
        .arg(m_sourceId)
        .arg(m_sourceName)
        .arg(m_state)
        .arg(m_live ? 1 : 0)
        .arg(m_windowVisible ? 1 : 0)
        .arg(m_watchIssued ? 1 : 0)
        .arg(m_watchPending ? 1 : 0)
        .arg(codeText(m_watchCode))
        .arg(m_width)
        .arg(m_height)
        .arg(m_fps, 0, 'f', 1)
        .arg(m_frames)
        .arg(codeText(m_lastCopyCode))
        .arg(m_screenName.isEmpty() ? QStringLiteral("default") : m_screenName)
        .arg(m_fullscreen ? 1 : 0)
        .arg(m_watchSource != nullptr && m_sourceView != nullptr ? 1 : 0);
}

// ---------------------------------------------------------------------------
// SourceProjectorNode
// ---------------------------------------------------------------------------

// Holds the uploaded picture. Created, used and destroyed on the scene-graph render thread
// (updatePaintNode/releaseResources/~node), so the QSGTextures it owns are only ever deleted there.
class SourceProjectorNode : public QSGSimpleTextureNode
{
public:
    explicit SourceProjectorNode(SourceProjectorItem *owner)
        : m_owner(owner)
    {
        setOwnsTexture(false);
        setFiltering(QSGTexture::Linear);
    }

    ~SourceProjectorNode() override
    {
        if (m_owner)
            m_owner->onNodeDestroyed();
        dropTextures();
    }

    // A new picture for this node. The QSGTexture is recreated per received frame: QSGTexture has
    // no public in-place image update, and the previous one is retired for a few frames because
    // the last submitted frame may still be sampling it.
    bool setFrame(const QImage &image, QQuickWindow *window)
    {
        if (window == nullptr || image.isNull())
            return false;
        QSGTexture *next = window->createTextureFromImage(image, QQuickWindow::TextureIsOpaque);
        if (next == nullptr)
            return false;
        next->setFiltering(QSGTexture::Linear);
        QSGTexture *previous = texture();
        setTexture(next);
        if (previous != nullptr && previous != next)
            m_retired.push_back({previous, 0});
        return true;
    }

    // Ages retired textures and deletes the ones no in-flight frame can still be sampling.
    void age()
    {
        for (auto &entry : m_retired)
            ++entry.second;
        while (!m_retired.empty() && m_retired.front().second > 2) {
            delete m_retired.front().first;
            m_retired.erase(m_retired.begin());
        }
    }

    // releaseResources(): the RHI is going away, so every texture must go with it now.
    void dropTextures()
    {
        for (auto &entry : m_retired)
            delete entry.first;
        m_retired.clear();
        // Do NOT call setTexture(nullptr): QSGSimpleTextureNode::setTexture asserts a non-null
        // texture. The node is deleted straight after this (releaseResources) or by the scene
        // graph, so nothing paints through the deleted texture again.
        if (QSGTexture *current = texture())
            delete current;
    }

    void clearOwner() { m_owner = nullptr; }

private:
    SourceProjectorItem *m_owner = nullptr;
    std::vector<std::pair<QSGTexture *, int>> m_retired;
};

// ---------------------------------------------------------------------------
// SourceProjectorItem
// ---------------------------------------------------------------------------

SourceProjectorItem::SourceProjectorItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);
    m_tick.setInterval(std::max(8, 1000 / sourceProjectorFps()));
    m_tick.setTimerType(Qt::PreciseTimer);
    connect(&m_tick, &QTimer::timeout, this, &SourceProjectorItem::onTick);
    m_tick.start();
}

SourceProjectorItem::~SourceProjectorItem()
{
    m_tick.stop();
    // The node is owned by the scene graph and destroyed on the render thread;
    // releaseResources() is the normal deletion point.
}

QObject *SourceProjectorItem::controller() const
{
    return m_controller;
}

void SourceProjectorItem::setController(QObject *controller)
{
    auto *projector = qobject_cast<SourceProjectorController *>(controller);
    if (m_controller == projector)
        return;
    m_controller = projector;
    m_serial = 0;
    m_image = QImage();
    m_dirty = false;
    setHasFrame(false);
    update();
    emit controllerChanged();
}

void SourceProjectorItem::setHasFrame(bool hasFrame)
{
    if (m_hasFrame == hasFrame)
        return;
    m_hasFrame = hasFrame;
    emit hasFrameChanged();
}

void SourceProjectorItem::onTick()
{
    SourceProjectorController *controller = m_controller;
    if (controller == nullptr)
        return;
    QQuickWindow *w = window();
    // Never fetch while the window is hidden: a minimised or hidden projector must cost nothing,
    // and the controller drops the engine watch as well (noteWindowVisible).
    const bool visible = w != nullptr && w->isVisible() && isVisible()
                         && w->visibility() != QWindow::Minimized
                         && w->visibility() != QWindow::Hidden;
    if (!visible)
        return;

    const qint32 code = controller->copyFrame(&m_image, &m_serial);
    if (code == FERROUS_OK) {
        m_dirty = true;
        setHasFrame(true);
        // One repaint per new picture: the scene graph uploads it in updatePaintNode.
        update();
        return;
    }
    if (code != FERROUS_E_AGAIN && code != FERROUS_OK) {
        const qint64 now = steadyNowMs();
        if (m_lastCopyWarningMs == 0 || (now - m_lastCopyWarningMs) > 5000) {
            m_lastCopyWarningMs = now;
            qInfo().noquote() << "[sourceprojector] source_view ->" << codeText(code);
        }
    }
}

QSGNode *SourceProjectorItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<SourceProjectorNode *>(oldNode);
    QQuickWindow *w = window();
    if (node == nullptr) {
        node = new SourceProjectorNode(this);
        m_node = node;
        // The node is new: whatever picture the item holds has never been uploaded.
        m_dirty = !m_image.isNull();
    }
    node->age();

    if (w != nullptr && m_dirty && !m_image.isNull()) {
        if (node->setFrame(m_image, w))
            m_dirty = false;
    }

    // Aspect-fit, centred on black - the egui source projector's scale (`app.rs`, a whole-window
    // `min` scale), so a 4:3 or vertical source is not stretched by a 16:9 window.
    QRectF target = boundingRect();
    if (m_image.width() > 0 && m_image.height() > 0 && !target.isEmpty()) {
        const qreal scale = std::min(target.width() / m_image.width(),
                                     target.height() / m_image.height());
        const QSizeF fitted(m_image.width() * scale, m_image.height() * scale);
        target = QRectF(QPointF(target.center().x() - fitted.width() / 2.0,
                                target.center().y() - fitted.height() / 2.0),
                        fitted);
    } else {
        target = QRectF();
    }
    node->setRect(target);
    return node;
}

void SourceProjectorItem::releaseResources()
{
    if (m_node != nullptr) {
        m_node->dropTextures();
        m_node->clearOwner();
        delete m_node;
        m_node = nullptr;
    }
    m_dirty = !m_image.isNull();
}

void SourceProjectorItem::onNodeDestroyed()
{
    m_node = nullptr;
}
