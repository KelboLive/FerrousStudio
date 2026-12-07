#pragma once

#include <QImage>
#include <QObject>
#include <QPointer>
#include <QQuickItem>
#include <QString>
#include <QTimer>

#include <QtQml/qqmlregistration.h>

struct FerrousEngine;
class EngineBridge;
class QLibrary;
class QQuickWindow;
class QSGNode;
class SourceProjectorNode;

// Source projector (docs/wip/ui-parity/SOURCE-PROJECTOR.md, docs/DESIGN-PROJECTOR.md §1.3/§10.3).
//
// A window that shows *one scene item* on its own, the Qt counterpart of the egui shell's source
// projector (`app.rs::source_projector_window`). The engine already renders this: `watch_source`
// composes the item alone, at its own size shrunk to fit the canvas, about 30 times a second and
// hands the picture back as RGBA on the CPU (`ferrous-engine/src/lib.rs`, `source_view`). There is
// no ring and no GPU consumer for this target, so the window uploads the CPU picture once per
// received frame - the cost is the engine's compose, not a second pass this shell could avoid.
//
// **One source at a time, engine-wide.** `Engine::watch_source` holds a single id; a second open
// replaces the first watch and says so in `reason`, instead of pretending two windows can watch
// two sources. The controller therefore owns at most one window: opening another source moves
// that window to the new item (the window keeps its screen/rect) and re-issues the watch.
//
// The controller is a QML singleton (not created by Main.qml, which this change may not touch), so
// an open projector outlives the Multiview dock it was opened from. The window itself is built
// from a `Component` the panel registers (`setWindowFactory`): a QML-created object cannot get a
// constructor argument, and building the window from C++ keeps its lifetime independent of the
// dock.
//
// The FFI calls are the two exports this build adds (`ferrous_engine_watch_source`,
// `ferrous_engine_source_view`). EngineBridge does not wrap them yet, so they are resolved from
// the already-loaded `ferrous_ffi.dll` the same way MixerBridge resolves its two audio exports
// (`QLibrary::resolve` on `EngineBridge::libraryPath()`, `PreventUnloadHint`): an older DLL leaves
// them null and the panel says the build predates the feature instead of crashing.
//
// Threading: every FFI call here runs on the GUI thread (the item's 30 Hz tick), never on the
// scene-graph render thread - `updatePaintNode` only uploads the QImage the GUI thread already
// holds.
class SourceProjectorController : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    // Set by the panel (`engineObject: engineBridge`); nothing resolves before it is assigned.
    Q_PROPERTY(QObject *engineObject READ engineObject WRITE setEngineObject NOTIFY engineChanged)
    // True while a projector window exists (open or waiting for its first picture).
    Q_PROPERTY(bool active READ active NOTIFY stateChanged)
    // True when a frame arrived within the last 2 s and the window is on screen.
    Q_PROPERTY(bool live READ live NOTIFY stateChanged)
    // One sentence for the card and the window's notice: "live · 320x180 · 30 fps", "waiting for
    // the source picture", "paused (window hidden)", "closed".
    Q_PROPERTY(QString state READ state NOTIFY stateChanged)
    // Why it is not showing what was asked: the engine is starting, the watch was replaced, the
    // item has no signal, the window is hidden. Empty when there is nothing to say.
    Q_PROPERTY(QString reason READ reason NOTIFY stateChanged)
    // Frames copied per second, measured from the item's own successful copies (1 Hz).
    Q_PROPERTY(double fps READ fps NOTIFY stateChanged)
    Q_PROPERTY(qulonglong sourceId READ sourceId NOTIFY stateChanged)
    Q_PROPERTY(QString sourceName READ sourceName NOTIFY stateChanged)
    // "320x180" once a frame has been copied; empty before that.
    Q_PROPERTY(QString sourceSize READ sourceSize NOTIFY stateChanged)
    Q_PROPERTY(QString screenName READ screenName NOTIFY stateChanged)
    Q_PROPERTY(bool fullscreen READ fullscreen NOTIFY stateChanged)

public:
    // The two ABI entry points, taken from the already-loaded engine DLL.
    using WatchSourceFn = qint32 (*)(FerrousEngine *, quint64);
    using SourceViewFn =
        qint32 (*)(FerrousEngine *, quint32 *, quint32 *, quint64 *, quint8 *, quint32, quint32 *);

    explicit SourceProjectorController(QObject *parent = nullptr);
    ~SourceProjectorController() override;

    QObject *engineObject() const;
    void setEngineObject(QObject *engine);

    bool active() const;
    bool live() const { return m_live; }
    QString state() const { return m_state; }
    QString reason() const { return m_reason; }
    double fps() const { return m_fps; }
    qulonglong sourceId() const { return m_sourceId; }
    QString sourceName() const { return m_sourceName; }
    QString sourceSize() const { return m_sourceSize; }
    QString screenName() const { return m_screenName; }
    bool fullscreen() const { return m_fullscreen; }

    // The panel hands in its `Component { SourceProjectorWindow {} }`. Without one the controller
    // refuses to open (the panel is the only thing that can build the window, since Main.qml is
    // not this change's to edit).
    Q_INVOKABLE void setWindowFactory(QObject *component);

    // Opens the source projector on `sourceId`, or moves the open window to it. Screen is matched
    // by name like the program projector; an unknown or empty name means the default screen.
    // Returns false and leaves `reason` set when the window cannot be shown.
    Q_INVOKABLE bool open(qulonglong sourceId, const QString &name, const QString &screenName,
                          bool fullscreen, int x, int y, int width, int height);
    Q_INVOKABLE void close();
    // Why Open is unavailable for this source ("" when it is not), in the controller's own words so
    // the row and its tooltip cannot disagree.
    Q_INVOKABLE QString openRefusal(qulonglong sourceId);
    Q_INVOKABLE void setFullscreen(bool on);
    Q_INVOKABLE void toggleFullscreen();
    // Diagnostics for the docs/evidence runs: one line, no newlines.
    Q_INVOKABLE QString report() const;

    // ---- from the window (GUI thread) -------------------------------------
    Q_INVOKABLE void noteWindowVisible(bool visible);
    Q_INVOKABLE void noteWindowScreen(const QString &screenName);
    Q_INVOKABLE void noteWindowGeometry(int x, int y, int width, int height);

    // ---- from SourceProjectorItem (GUI thread, once per tick) --------------
    // Copies the newest frame into `target` (resized to the item's format/size on a size change)
    // and reports the serial it holds. FERROUS_OK means `target` holds a new picture;
    // FERROUS_E_AGAIN means nothing changed or no picture exists yet.
    qint32 copyFrame(QImage *target, quint64 *serial);

signals:
    void engineChanged();
    void stateChanged();
    // The window object exists/changed; the QML side does not need this (it binds to the
    // properties), it is for the panel's diagnostics.
    void windowChanged();

private slots:
    void poll();

private:
    bool issueWatch(bool clear);
    void releaseWatch();
    void resolveFfi();
    void destroyWindow();
    void updateStates();
    FerrousEngine *engineHandle() const;

    EngineBridge *m_bridge = nullptr;
    QPointer<QObject> m_factory;
    QPointer<QObject> m_window;
    QTimer m_pollTimer;

    QLibrary *m_extraLibrary = nullptr;
    WatchSourceFn m_watchSource = nullptr;
    SourceViewFn m_sourceView = nullptr;
    bool m_resolveTried = false;
    QString m_libraryPath;

    quint64 m_engineEpoch = 0;
    qulonglong m_sourceId = 0;
    QString m_sourceName;
    QString m_screenName;
    bool m_screenFound = true;
    bool m_fullscreen = false;
    bool m_windowVisible = false;

    // Whether the engine currently holds *our* watch. Set only by a successful watch call.
    bool m_watchIssued = false;
    bool m_watchPending = false;
    qint32 m_watchCode = 0;

    QString m_notice; // "X replaced Y: ..." until the next open/close
    QString m_state = QStringLiteral("closed");
    QString m_reason;
    QString m_sourceSize;
    bool m_live = false;

    // Frame/picture bookkeeping, from copyFrame.
    qint64 m_lastFrameMs = 0;
    quint64 m_frames = 0;
    quint32 m_width = 0;
    quint32 m_height = 0;
    qint32 m_lastCopyCode = 0;
    double m_fps = 0.0;
    quint64 m_fpsFrames = 0;
    qint64 m_fpsMs = 0;
    int m_geometryX = 0;
    int m_geometryY = 0;
    int m_geometryW = 0;
    int m_geometryH = 0;
};

// Draws the controller's newest QImage as an ordinary scene-graph node, so the window's notice and
// black bars render above/below it. GUI thread: one FFI read per tick (30 fps), no render-thread
// FFI, and the tick does nothing while the window is hidden. The picture is copied into a QImage
// the item owns and uploaded in updatePaintNode as a QSGTexture (RGBA8888, opaque); the QSGTexture
// is recreated per received frame because QSGTexture has no public in-place image update, and the
// previous one is retired for a few frames before it is deleted (the pattern the projector node
// uses for its views).
class SourceProjectorItem : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QObject *controller READ controller WRITE setController NOTIFY controllerChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)

public:
    explicit SourceProjectorItem(QQuickItem *parent = nullptr);
    ~SourceProjectorItem() override;

    QObject *controller() const;
    void setController(QObject *controller);

    bool hasFrame() const { return m_hasFrame; }

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~SourceProjectorNode on the render thread.
    void onNodeDestroyed();

signals:
    void controllerChanged();
    void hasFrameChanged();

private slots:
    void onTick();

private:
    void setHasFrame(bool hasFrame);

    SourceProjectorController *m_controller = nullptr;
    QTimer m_tick;
    QImage m_image;
    quint64 m_serial = 0;
    bool m_dirty = false;
    bool m_hasFrame = false;
    qint64 m_lastCopyWarningMs = 0;

    // Render-thread-only state: the node the scene graph owns.
    SourceProjectorNode *m_node = nullptr;
};
