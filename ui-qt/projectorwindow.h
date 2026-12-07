#pragma once

#include <QAbstractListModel>
#include <QAbstractItemModel>
#include <QElapsedTimer>
#include <QObject>
#include <QPointer>
#include <QQuickItem>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>

#include <QtQml/qqmlregistration.h>

#include <array>
#include <atomic>
#include <cstdint>

class EngineBridge;
class QQuickWindow;
class QSGNode;
class ProjectorTextureNode;

struct FerrousSharedPreview;

// Projector output windows (docs/DESIGN-PROJECTOR.md, docs/wip/ui-parity/PROJECTOR-OUTPUT.md).
//
// A projector is a top-level QQuickWindow that draws the engine's *program* shared D3D12 ring.
// There is no second compose, no CPU read-back and no per-frame copy: the window samples the same
// BGRA8 texture the Preview dock samples, through the same acquire/Wait/Signal(free_value)/
// release protocol (TextureItem's engine path, VerticalTextureItem, StudioTextureItem).
//
// The engine owns one ring per target, and this shell can have more than one window drawing the
// program ring. The ring is therefore *requested* by a set of owners (EngineBridge's
// ProgramRingOwner: the Preview dock and the projector set), enabled by the first and disabled by
// the last, so closing a projector can never turn off the ring the dock is still drawing.
//
// Consumer leases. The ring serves up to MAX_CONSUMERS (4) consumers with one fence per consumer
// per slot (crates/ferrous-render/src/shared.rs, `SharedSlot::fences`): consumer k waits for
// `signal_value` on *its* fence and signals `free_value` on that same fence, and the producer only
// waits on the fences of consumers that actually acquired the slot. Every open projector window is
// one consumer; the Preview dock is asked for as two (its lease spans a frame boundary, so an
// acquire can land while it is open - EngineBridge::kPreviewPaneConsumers), so the controller asks
// for `desiredConsumers()` (one per open window, plus two for the dock when it draws the same ring,
// clamped to the engine's MAX_CONSUMERS) and, once the ring serves N, N windows draw concurrently
// instead of time-sharing.
// `acquire_shared_target` names the index per lease (`FerrousSharedPreview::consumer_index`, which
// is the number of leases held on the generation at that instant), so the Qt-side cache key is the
// whole lease identity: (generation, ring slot, consumer_index). A window that is handed a
// different index than last frame opens that index's fence as a new cache entry rather than
// waiting on a value another consumer owns.
//
// When the generated count is short of what the shell asked for (a dock joining after the windows
// raised nothing, or more than four windows' worth of leases), the acquire answers FERROUS_E_AGAIN
// for the frames it collides on, which is safe - the window keeps its last picture and paints again
// on its next tick, and the card says the ring is shared. PROJECTOR-OUTPUT.md §2/§7 records the
// gap. The Preview dock keys its fence/QSGTexture cache by consumer index too, so a lease handed to
// consumer 1 does not reuse consumer 0's fence.
//
// Targets: `program` is projected from the engine's program ring. `scene` and `multiview` need an
// engine target and a grid compose that this engine does not publish (there is no `scene:{name}`
// target and no grid compose in ferrous-engine), so their cards refuse to open and say why. No
// feature is faked with a per-frame copy or a second compose.
class ProjectorWindowModel : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        SlotRole = Qt::UserRole + 1,
        IndexRole,
        IdRole,
        TitleRole,
        TargetRole,
        TargetLabelRole,
        SceneRole,
        ScreenRole,
        ScreenFoundRole,
        FullscreenRole,
        AlwaysOnTopRole,
        XRole,
        YRole,
        WidthRole,
        HeightRole,
        LiveRole,
        StateRole,
        ReasonRole,
        FpsRole,
        GenerationRole,
        SourceSizeRole,
    };

    // One open projector window. GUI-thread data only; the render-thread state lives in the
    // controller's SlotState atomics so the scene graph never reads a QString.
    struct Row {
        int slot = -1;
        int index = -1;
        QString id;
        QString title;
        QString target = QStringLiteral("program");
        QString targetLabel = QStringLiteral("Program");
        QString scene;
        QString screen;
        bool screenFound = true;
        bool fullscreen = false;
        bool alwaysOnTop = false;
        int x = 0;
        int y = 0;
        int width = 960;
        int height = 540;
        bool live = false;
        QString state;
        QString reason;
        QString sourceSize;
        double fps = 0.0;
        quint64 generation = 0;
    };

    explicit ProjectorWindowModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    const Row *rowAt(int row) const;
    Row *rowAt(int row);
    int rowForSlot(int slot) const;
    int rowForIndex(int index) const;
    int addRow(const Row &row);
    void removeRowAt(int row);
    void touchRow(int row);

private:
    QVector<Row> m_rows;
};

class ProjectorOutputController : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    // The engine bridge, set once from Main.qml (`engineObject: engineBridge`). A QML-created
    // object cannot take a constructor argument, so the dependency is a property; everything
    // starts on the first assignment.
    Q_PROPERTY(QObject *engineObject READ engineObject WRITE setEngineObject NOTIFY engineChanged)
    // One row per open projector window; an Instantiator in Main.qml creates a ProjectorWindow per
    // row and destroys it when the row goes away.
    Q_PROPERTY(QAbstractItemModel *windows READ windows CONSTANT)
    Q_PROPERTY(int openCount READ openCount NOTIFY stateChanged)
    // The engine's shared ring serves MAX_CONSUMERS windows, but a projector is a display someone
    // watches: four open windows is the shell's own bound (each draws fewer frames beyond that).
    Q_PROPERTY(int maxOpen READ maxOpen CONSTANT)
    // Bumps whenever projectorStates() changed, so a panel binding re-evaluates.
    Q_PROPERTY(int revision READ revision NOTIFY stateChanged)
    // multiview projector index (as string) -> { open, slot, live, state, reason, screen,
    // screenFound, fullscreen, alwaysOnTop, windowText, fps, sourceSize }. The cards in
    // MultiviewPanel.qml read this; it is rebuilt only when something actually moved.
    Q_PROPERTY(QVariantMap projectorStates READ projectorStates NOTIFY stateChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QStringList screens READ screens NOTIFY screensChanged)

public:
    static constexpr int kMaxOpen = 4;

    explicit ProjectorOutputController(QObject *parent = nullptr);
    ~ProjectorOutputController() override;

    QObject *engineObject() const;
    void setEngineObject(QObject *engine);

    QAbstractItemModel *windows() const;
    int openCount() const { return m_model ? m_model->rowCount() : 0; }
    int maxOpen() const { return kMaxOpen; }
    int revision() const { return m_revision; }
    QVariantMap projectorStates() const { return m_states; }
    QString statusText() const { return m_statusText; }
    QString detail() const { return m_detail; }
    QStringList screens() const { return m_screens; }

    // Opens (or re-focuses) the projector at multiview projector `index`.
    // `target` must be "program"; anything else is refused with a reason instead of a window that
    // would have to fake its picture. Returns the window slot, or -1.
    Q_INVOKABLE int openProjector(int index, const QString &id, const QString &target,
                                  const QString &scene, const QString &display, bool fullscreen,
                                  int x, int y, int width, int height);
    Q_INVOKABLE void closeSlot(int slot);
    Q_INVOKABLE void closeProjectorIndex(int index);
    Q_INVOKABLE void closeAll();
    // The multiview config lost projector `index` (the card's remove): close that window and shift
    // every open window after it down one, because the rows are addressed by config index.
    Q_INVOKABLE void noteProjectorRemoved(int index);
    Q_INVOKABLE bool isIndexOpen(int index) const;
    Q_INVOKABLE int slotForIndex(int index) const;
    // How many consumer leases the windows need: one per open projector window, plus what the
    // Preview dock needs for the same program ring (two: it paints one lease and prefetches the
    // next); clamped to [1, EngineBridge::kMaxConsumers] (the engine's MAX_CONSUMERS). This is what
    // the ring is requested with, and what `ringConsumers()` is compared against for the per-window
    // state text and the evidence report.
    Q_INVOKABLE int desiredConsumers() const;
    // How many consumers the ring's current generation actually serves, as reported by the last
    // successful acquire (0 until one answered, i.e. "not known yet").
    Q_INVOKABLE int ringConsumers() const;
    // Why the card's Open is disabled ("" when it is not). Kept here, not in QML, so the panel and
    // the state rows cannot disagree about the reason.
    Q_INVOKABLE QString openRefusal(const QString &target) const;
    Q_INVOKABLE QVariantMap stateForIndex(int index) const;

    // From the window (GUI thread).
    Q_INVOKABLE void setWindowVisible(int slot, bool visible);
    // From the window's texture item (GUI thread), at its tick: whether the window it draws in is
    // exposed (AUDIT-PREVIEW C5). A minimised, hidden or DWM-cloaked projector withdraws the ring
    // while no other open window still demands it, and re-requests on the transition.
    Q_INVOKABLE void noteWindowExposed(int slot, bool exposed);
    Q_INVOKABLE void noteWindowGeometry(int slot, int x, int y, int width, int height);
    Q_INVOKABLE void noteWindowScreen(int slot, const QString &screenName);
    Q_INVOKABLE void noteWindowFullscreen(int slot, bool fullscreen);
    Q_INVOKABLE void setAlwaysOnTop(int slot, bool on);
    Q_INVOKABLE bool alwaysOnTop(int slot) const;
    Q_INVOKABLE QString report() const;

    // ---- render thread (ProjectorTextureItem) ------------------------------
    // Answered from atomics: the render thread never reads a QObject property.
    bool demandSignal(int slot) const;
    bool showing(int slot) const;
    bool slotOpen(int slot) const;
    // ferrous_preview_shared_acquire(handle, out) on the program target.
    qint32 acquire(int slot, FerrousSharedPreview *out);
    // ferrous_preview_shared_release(handle, generation); generations are process-unique and the
    // engine releases *this* lease only (the generation's lease count drops by one, so a closing
    // window never drops a lease another window still holds).
    void release(int slot, quint64 generation);
    // Records the lease the acquire named: consumer index, ring slot, generation, size, serial and
    // how many consumers the generation serves.
    void noteFrame(int slot, const FerrousSharedPreview &preview);
    void noteAcquireFailure(int slot, int code);
    void noteLuidMismatch(int slot, qint64 engineLuid, qint64 qtLuid);
    void noteDeviceError(int slot, int hresult);
    EngineBridge *bridge() const { return m_bridge; }

signals:
    void engineChanged();
    void stateChanged();
    void screensChanged();

private slots:
    void poll();

private:
    struct SlotState {
        std::atomic<bool> open{false};
        std::atomic<bool> demand{false};
        // The window is exposed (visible, not minimised/hidden, Qt says exposed). Demand is the
        // QML-side `visible`; both are needed: a minimised window keeps `visible == true`.
        std::atomic<bool> exposed{true};
        std::atomic<bool> showing{false};
        std::atomic<quint64> serial{0};
        std::atomic<quint64> frames{0};
        std::atomic<qint64> lastFrameMs{0};
        std::atomic<int> width{0};
        std::atomic<int> height{0};
        std::atomic<quint64> generation{0};
        std::atomic<int> lastAcquireCode{0};
        std::atomic<int> deviceError{0};
        std::atomic<qint64> engineLuid{0};
        std::atomic<qint64> qtLuid{0};
        std::atomic<bool> luidMismatch{false};
        // The lease this window last held, as the acquire named it. `consumer` is the fence this
        // window waited on and signalled (its own, even when another window samples the same ring
        // slot); `ringSlot` is which of the ring's three slots it sampled. Both are per window, so
        // two windows on one slot never share a wait value.
        std::atomic<quint32> consumer{0};
        std::atomic<quint32> ringSlot{0};
        // Last FERROUS_E_AGAIN from the acquire: the ring was serving another window at that
        // instant. Diagnostics only (the state text); it is not a lease and never blocks anything.
        std::atomic<qint64> lastAgainMs{0};
    };

    void start();
    void resetSlot(int slot);
    int freeSlot() const;
    bool anyWindowDemand() const;
    void requestRing();
    void withdrawRing();
    void refreshScreens();
    void updateStates();
    QString persistedKey(int index, const QString &id) const;
    void loadPlacement(int index, const QString &id, int *x, int *y, int *width, int *height,
                       QString *screen, bool *fullscreen, bool *onTop) const;
    void savePlacement(int slot) const;
    static QString screenStateText(const ProjectorWindowModel::Row &row);

    EngineBridge *m_bridge = nullptr;
    QPointer<ProjectorWindowModel> m_model;
    QTimer m_pollTimer;

    std::array<SlotState, kMaxOpen> m_slots;

    bool m_started = false;
    bool m_ringRequested = false;
    bool m_ringFailed = false;
    QString m_ringReason;
    quint64 m_engineEpoch = 0;
    quint64 m_gpuEpoch = 0;
    qint64 m_requestedAtMs = 0;
    qint64 m_lastReenableMs = 0;
    int m_reenableAttempts = 0;
    // Consumers the ring was last requested with. Only ever raised within an epoch (see
    // requestRing), reset by withdrawRing and by an engine/gpu epoch change.
    int m_consumersRequested = 0;
    // Consumers the current generation serves, learned from the acquire. Written on the render
    // thread, read by the GUI thread for the state text/report.
    std::atomic<int> m_ringConsumers{0};

    int m_revision = 0;
    QVariantMap m_states;
    QString m_statusText = QStringLiteral("projector output idle");
    QString m_detail = QStringLiteral("not started");
    QStringList m_screens;
    // 1 Hz publication rate per window, from the frame counters the render thread reports.
    std::array<double, kMaxOpen> m_slotFps{};
    std::array<quint64, kMaxOpen> m_fpsFrames{};
    qint64 m_fpsMs = 0;
};

// Draws the program shared ring in a projector window as an ordinary scene-graph node, so the
// window's no-signal notice and context menu render above it.
//
// The protocol is StudioTextureItem's/VerticalTextureItem's engine path verbatim: one lease per
// painted frame, OpenSharedResource1 on the window's own D3D11 device, OpenSharedFence for the
// consumer the acquire named, Wait(signal_value) before Qt records its draws, Signal(free_value)
// from afterFrameEnd and release. Textures/fences/last-signalled values are cached per
// (generation, ring slot, consumer_index) - the lease identity - so two windows on the same ring
// slot keep independent wait values and a window whose consumer index moved can never signal
// another consumer's fence. The acquire is rate-gated to the projector's cadence (30 fps by
// default): the ring publishes at the program rate and a projector samples a slice of it, so the
// slower the projector asks the less it can collide while the ring still serves one consumer.
class ProjectorTextureItem : public QQuickItem
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QObject *controller READ controller WRITE setController NOTIFY controllerChanged)
    Q_PROPERTY(int slot READ slot WRITE setSlot NOTIFY slotChanged)
    Q_PROPERTY(bool hasFrame READ hasFrame NOTIFY hasFrameChanged)

public:
    explicit ProjectorTextureItem(QQuickItem *parent = nullptr);
    ~ProjectorTextureItem() override;

    QObject *controller() const;
    void setController(QObject *controller);

    int slot() const { return m_slot; }
    void setSlot(int slot);

    bool hasFrame() const { return m_hasFrame; }

    QSGNode *updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *data) override;
    void releaseResources() override;

    // Called from ~ProjectorTextureNode on the render thread.
    void onNodeDestroyed(ProjectorTextureNode *node);

signals:
    void controllerChanged();
    void slotChanged();
    void hasFrameChanged();

private slots:
    void onTick();

private:
    void setHasFrame(bool hasFrame);
    int projectorFps() const;

    ProjectorOutputController *m_controller = nullptr;
    int m_slot = -1;
    QTimer m_tick;
    bool m_hasFrame = false;
    // The projector window was seen exposed at least once. Before that, "visible but not exposed
    // yet" is the open's first paint, not an occlusion: treating it as hidden would withdraw the
    // ring the open just requested and re-request it a tick later.
    bool m_sawExposed = false;
    std::atomic<bool> m_connectedRenderSignals{false};
    // Render thread: when this window last asked the ring for a slot (the projector's cadence).
    qint64 m_gateMs = 0;
    // Render thread: the generation this window last logged a first frame for.
    quint64 m_loggedGeneration = 0;

    // Render-thread-only state.
    ProjectorTextureNode *m_node = nullptr;
};
