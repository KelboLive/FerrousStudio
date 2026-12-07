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
// The ring keeps `consumers = 1` on purpose. The engine hands a consumer index out by the number
// of leases currently held (crates/ferrous-engine/src/lib.rs, acquire_shared_target), so two
// per-frame consumers on one target would swap consumer 0/1 between frames and signal each other's
// fences. At one consumer the second window's acquire simply answers FERROUS_E_AGAIN for that
// frame, which is safe: it keeps its last picture and paints again on its next tick. The
// projector asks at 30 fps (the rate DESIGN-PROJECTOR §5 gives it), so it contends with the dock
// on a minority of frames. PROJECTOR-OUTPUT.md records the exact condition for true N consumers.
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
    // Why the card's Open is disabled ("" when it is not). Kept here, not in QML, so the panel and
    // the state rows cannot disagree about the reason.
    Q_INVOKABLE QString openRefusal(const QString &target) const;
    Q_INVOKABLE QVariantMap stateForIndex(int index) const;

    // From the window (GUI thread).
    Q_INVOKABLE void setWindowVisible(int slot, bool visible);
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
    // ferrous_preview_shared_release(handle, generation); generations are process-unique.
    void release(int slot, quint64 generation);
    void noteFrame(int slot, quint64 serial, int width, int height, quint32 ringSlot,
                   quint64 generation);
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
    };

    void start();
    void resetSlot(int slot);
    int freeSlot() const;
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
// from afterFrameEnd and release. Textures/fences are cached per (generation, ring slot, consumer)
// so a consumer id that ever moved could not make us signal another consumer's fence. The acquire
// is rate-gated to the projector's cadence (30 fps by default): the ring publishes at the program
// rate, a projector samples a slice of it, and the slower the projector asks the less it can
// contend with the Preview dock for the single program lease.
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
    std::atomic<bool> m_connectedRenderSignals{false};
    // Render thread: when this window last asked the ring for a slot (the projector's cadence).
    qint64 m_gateMs = 0;

    // Render-thread-only state.
    ProjectorTextureNode *m_node = nullptr;
};
