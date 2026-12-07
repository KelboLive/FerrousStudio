#pragma once

#include <QByteArray>
#include <QElapsedTimer>
#include <QHash>
#include <QLibrary>
#include <QMutex>
#include <QPointer>
#include <atomic>
#include <QObject>
#include <QSet>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>
#include <QWindow>

#include <ferrous.h>

#include <functional>

class ProfileStore;

// Runtime bridge to the Rust engine FFI (ferrous_ffi.dll).
//
// The shell must run without the DLL, so EngineBridge only loads it when it is
// present, resolves every entry point it uses explicitly, verifies the ABI, and
// then creates one engine instance with defaults. A missing/incomplete DLL or a
// failed engine start is reported in the toolbar/status bar and is never fatal.
//
// Lifecycle (new ABI):
//   * ferrous_engine_start_async() returns a handle immediately; the engine is
//     "starting" until FERROUS_EV_ENGINE_STARTED (or ..._START_FAILED) is polled.
//   * ferrous_engine_apply_settings_async() parses JSON synchronously, queues
//     the apply, and signals FERROUS_EV_SETTINGS_APPLIED / ..._FAILED.
//   * ferrous_engine_poll_event() is called from a 50 Hz QTimer on the GUI
//     thread. It never blocks, including while the worker applies settings.
//
// Older DLLs without the async entry points are supported through the original
// synchronous create/apply path (which blocks ~1 s on the GUI thread).
//
// Lookup order:
//   1. FERROUS_FFI_DLL (or the FERRROUS_FFI_DLL spelling from the task brief)
//   2. <exe dir>\ferrous_ffi.dll
//   3. <exe dir>\..\..\target\release\ferrous_ffi.dll
class QWindow;

class EngineBridge final : public QObject
{
    Q_OBJECT

    Q_PROPERTY(QString status READ status NOTIFY statusChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY statusChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY statusChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY statusChanged)
    Q_PROPERTY(QString engineVersion READ engineVersion NOTIFY statusChanged)
    Q_PROPERTY(QString renderer READ renderer NOTIFY statusChanged)
    Q_PROPERTY(int sceneCount READ sceneCount NOTIFY statusChanged)
    Q_PROPERTY(double engineFps READ engineFps NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)
    Q_PROPERTY(QString statusJson READ statusJson NOTIFY statusChanged)
    Q_PROPERTY(QString settingsPath READ settingsPath NOTIFY statusChanged)
    Q_PROPERTY(QString state READ state NOTIFY statusChanged)
    Q_PROPERTY(bool busy READ busy NOTIFY statusChanged)
    Q_PROPERTY(bool asyncStart READ asyncStart NOTIFY statusChanged)
    Q_PROPERTY(bool loaded READ loaded NOTIFY statusChanged)
    Q_PROPERTY(bool ready READ ready NOTIFY statusChanged)
    Q_PROPERTY(bool running READ running NOTIFY statusChanged)
    Q_PROPERTY(int eventCount READ eventCount NOTIFY eventsChanged)
    Q_PROPERTY(int droppedEvents READ droppedEvents NOTIFY eventsChanged)
    Q_PROPERTY(QString lastEvent READ lastEvent NOTIFY eventsChanged)
    Q_PROPERTY(QString lastEventKind READ lastEventKind NOTIFY eventsChanged)
    Q_PROPERTY(bool lastEventError READ lastEventError NOTIFY eventsChanged)
    Q_PROPERTY(QStringList eventLog READ eventLog NOTIFY eventsChanged)

    // ---- Device epoch / GPU recovery (M2 stage 5) --------------------------
    // Folded from the `gpu` object of ferrous_engine_stats_json (M2 stage 4):
    //   "gpu": { "epoch", "resets", "recovering", "cpu_fallback", "reason" }
    // `gpuAvailable` is false while the document has no `gpu` object (an engine
    // older than the field): the shell then stays quiet instead of showing a
    // banner forever. `gpuEpoch` changes only when the compositor was rebuilt,
    // so it is the "everything you opened from the device is dead" signal.
    Q_PROPERTY(bool gpuAvailable READ gpuAvailable NOTIFY gpuChanged)
    Q_PROPERTY(quint64 gpuEpoch READ gpuEpoch NOTIFY gpuChanged)
    Q_PROPERTY(int gpuResets READ gpuResets NOTIFY gpuChanged)
    Q_PROPERTY(bool gpuRecovering READ gpuRecovering NOTIFY gpuChanged)
    Q_PROPERTY(bool gpuCpuFallback READ gpuCpuFallback NOTIFY gpuChanged)
    Q_PROPERTY(QString gpuReason READ gpuReason NOTIFY gpuChanged)

    // ---- Window exposure gating (docs/wip/perf/AUDIT-PREVIEW.md C5) -------------
    // Whether the shell's main window is actually on screen. A ring is a request, and a requested
    // ring makes the engine keep composing; nothing may keep that request while no window can draw
    // the picture. This is Qt's exposure state (isExposed/visibility) plus DWM's cloaked flag
    // (another virtual desktop, a host-cloaked window). *Coverage by another window is not
    // detectable* and is not claimed here - see the doc for what the platform does and does not
    // report. `previewExposureChanged` is the one signal every preview consumer follows: withdraw
    // the ring request while false, re-request on the transition exactly as on show.
    Q_PROPERTY(bool previewExposed READ previewExposed NOTIFY previewExposureChanged)

    // Engine scene collection, parsed from ferrous_engine_collection_json().
    // `scenes` is the whole list (each entry carries index/id/name/active/
    // sourceCount); `sources` is the active scene's item list in engine order
    // (bottom-most first) with id/name/kind/visible/locked and the whole
    // transform (x/y/scaleX/scaleY/rotation/crop*/opacity).
    // The names the shell opened (ProfileStore): what the app bar chips show. Empty before open.
    Q_PROPERTY(QString collectionName READ collectionName NOTIFY collectionChanged)
    Q_PROPERTY(QString profileName READ profileName NOTIFY collectionChanged)
    Q_PROPERTY(QVariantList scenes READ scenes NOTIFY collectionChanged)
    Q_PROPERTY(QVariantList sources READ sources NOTIFY collectionChanged)
    // The Sources tree: `sources` re-ordered so a group is followed by its members (indented by
    // `depth`), minus the members of a collapsed group. Every row is the same map as in `sources`
    // (its `index` is still the engine list position, the argument moveSource takes). Selection and
    // keyboard navigation run on this list, so they can never land on a hidden row.
    Q_PROPERTY(QVariantList sourceRows READ sourceRows NOTIFY collectionChanged)
    // Id of the group the last groupSources() call created (0 before any).
    Q_PROPERTY(qulonglong lastGroupId READ lastGroupId NOTIFY collectionChanged)
    Q_PROPERTY(int activeScene READ activeScene NOTIFY collectionChanged)
    Q_PROPERTY(QString activeSceneName READ activeSceneName NOTIFY collectionChanged)
    // The last FERROUS_EV_SOURCE_ERROR text as the engine sent it. The row prefers the
    // attributed cache, but this is what the engine actually reported, for evidence.
    Q_PROPERTY(QString lastSourceErrorText READ lastSourceErrorText NOTIFY sourceStatesChanged)
    Q_PROPERTY(QString collectionJson READ collectionJson NOTIFY collectionChanged)
    Q_PROPERTY(QString collectionStatus READ collectionStatus NOTIFY collectionChanged)

    // ---- Source catalog and capture enumeration (DESIGN-SOURCE-EDITOR) ------
    // `sourceKinds` is ferrous_source_kinds_json() parsed once: every kind the engine can create
    // on this platform with its group, help, create rule and per-field editor metadata. The Add
    // Source menu and the per-source editor are generated from it; QML holds no kind table.
    // `sourceKindGroups` is the sections in catalog order. `monitors`/`windows`/`cameras` are the
    // three capture-probe exports, refreshed on demand on a worker (never at launch); every entry
    // keeps `sourceText`, the raw `source` JSON, so a pick is sent back verbatim and a 64-bit
    // adapter LUID never passes through QML's number type. `audioInputs`/`audioOutputs` come from
    // the existing audio device enumeration.
    Q_PROPERTY(QVariantList sourceKinds READ sourceKinds NOTIFY sourceCatalogChanged)
    Q_PROPERTY(QVariantList sourceKindGroups READ sourceKindGroups NOTIFY sourceCatalogChanged)
    Q_PROPERTY(QString sourceCatalogStatus READ sourceCatalogStatus NOTIFY sourceCatalogChanged)
    Q_PROPERTY(QVariantList monitors READ monitors NOTIFY deviceListsChanged)
    Q_PROPERTY(QVariantList windows READ windows NOTIFY deviceListsChanged)
    Q_PROPERTY(QVariantList cameras READ cameras NOTIFY deviceListsChanged)
    Q_PROPERTY(QVariantList audioInputs READ audioInputs NOTIFY deviceListsChanged)
    Q_PROPERTY(QVariantList audioOutputs READ audioOutputs NOTIFY deviceListsChanged)
    Q_PROPERTY(QVariantMap deviceListStates READ deviceListStates NOTIFY deviceListsChanged)
    Q_PROPERTY(QVariantList sourceStates READ sourceStates NOTIFY sourceStatesChanged)

    // ---- OBS plugin sources (docs/PLAN-OBS-PLUGIN-HOST.md) ------------------
    // `obsHost` is the last ferrous_obs_source_types_json() snapshot's envelope, flattened:
    // {state, reason, message, version, hostPath, hostPresent, obsDir, obsFound, count, limit,
    //  truncated, ageMs}. `state` is the ABI's word for the type scan (not_found / starting /
    // ready / error), never a UI guess. `obsTypes` is its `types` array; the picker rows come
    // from choicesFor("obs_plugins").
    Q_PROPERTY(QVariantMap obsHost READ obsHost NOTIFY deviceListsChanged)
    Q_PROPERTY(QVariantList obsTypes READ obsTypes NOTIFY deviceListsChanged)

public:
    explicit EngineBridge(QObject *parent = nullptr);
    ~EngineBridge() override;

    QString status() const { return m_status; }
    QString detail() const { return m_detail; }
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString engineVersion() const { return m_engineVersion; }
    QString renderer() const { return m_renderer; }
    int sceneCount() const { return m_sceneCount; }
    double engineFps() const { return m_engineFps; }
    QString lastError() const { return m_lastError; }
    QString statusJson() const { return m_statusJson; }
    QString settingsPath() const { return m_settingsPath; }

    // absent / loaded / starting / running / applying / busy / failed.
    QString state() const { return m_state; }
    bool busy() const { return m_state == QLatin1String("starting")
                              || m_state == QLatin1String("applying"); }
    bool asyncStart() const { return m_asyncStart; }

    bool loaded() const { return m_library != nullptr; }
    bool ready() const { return m_ready; }
    bool running() const { return m_engine != nullptr; }

    // The shell's own settings/scene store (null before the constructor opens
    // it, never null afterwards). MigrateBridge reaches it through this.
    ProfileStore *profileStore() const { return m_profileStore; }
    QString collectionName() const;
    QString profileName() const;

    int eventCount() const { return m_eventCount; }
    int droppedEvents() const { return m_droppedEvents; }
    QString lastEvent() const { return m_lastEvent; }
    QString lastEventKind() const { return m_lastEventKind; }
    bool lastEventError() const { return m_lastEventError; }
    QStringList eventLog() const { return m_eventLog; }

    QVariantList scenes() const { return m_scenes; }
    QVariantList sources() const { return m_sources; }
    QVariantList sourceRows() const { return m_sourceRows; }
    qulonglong lastGroupId() const { return m_lastGroupId; }
    int activeScene() const { return m_activeScene; }
    QString activeSceneName() const { return m_activeSceneName; }
    QString lastSourceErrorText() const { return m_lastSourceErrorText; }
    QString collectionJson() const { return m_collectionJsonText; }
    QString collectionStatus() const { return m_collectionStatus; }

    QVariantList sourceKinds() const { return m_sourceKinds; }
    QVariantList sourceKindGroups() const { return m_sourceKindGroups; }
    QString sourceCatalogStatus() const { return m_sourceCatalogStatus; }
    QVariantList monitors() const { return m_monitors; }
    QVariantList windows() const { return m_windows; }
    QVariantList cameras() const { return m_cameras; }
    QVariantList audioInputs() const { return m_audioInputs; }
    QVariantList audioOutputs() const { return m_audioOutputs; }
    QVariantMap deviceListStates() const { return m_deviceListStates; }
    QVariantList sourceStates() const { return m_sourceStates; }
    QVariantMap obsHost() const { return m_obsHost; }
    QVariantList obsTypes() const { return m_obsTypes; }

    bool gpuAvailable() const { return m_gpuAvailable; }
    quint64 gpuEpoch() const { return m_gpuEpoch; }
    int gpuResets() const { return m_gpuResets; }
    bool gpuRecovering() const { return m_gpuRecovering; }
    bool gpuCpuFallback() const { return m_gpuCpuFallback; }
    QString gpuReason() const { return m_gpuReason; }

    bool previewExposed() const { return m_previewExposed; }
    // One line for evidence runs: the last exposure evaluation and the owners that asked.
    Q_INVOKABLE QString occlusionReport();

    // Re-read ferrous_engine_collection_json() and rebuild `scenes`/`sources`.
    // Called on engine events and after every successful mutation; also exposed
    // for the UI's explicit refresh.
    Q_INVOKABLE bool refreshCollection();

    // Current engine settings document (for diagnostics and the generation
    // change verify step). Empty on error.
    Q_INVOKABLE QString settingsJson();
    // A timestamped PNG path under the user's Pictures folder for the Preview
    // dock's Snapshot key. Creates the folder; does not write the image.
    Q_INVOKABLE QString snapshotPath();
    // A path check for editors that name a media file (a stinger/matte
    // transition). QML cannot stat a path; the engine's media source opens the
    // same string, so a missing file is a real "no video will play" condition.
    // Empty is false: callers treat an empty path as "no media chosen".
    Q_INVOKABLE bool fileExists(const QString &path) const;
    // First-run default: when the shell has a fresh profile, the engine is still on the stock
    // libx264 encoder, and pre-flight proved NVENC, switch to h264_nvenc with the measured low-GPU
    // profile (p3, no B-frames, balanced effort) once. Never overwrites a saved or chosen encoder.
    Q_INVOKABLE void autoSelectEncoderForFreshProfile(const QStringList &available);

    // Scene CRUD (indices are positions in the current collection).
    Q_INVOKABLE bool addScene(const QString &name = QString());
    Q_INVOKABLE bool removeScene(int index);
    Q_INVOKABLE bool renameScene(int index, const QString &name);
    Q_INVOKABLE bool moveScene(int from, int to);
    Q_INVOKABLE bool setActiveScene(int index);

    // Source CRUD. `addSourceKind` creates a catalog default and refuses a pick-first kind;
    // `addSourceFromSource` creates from a whole `source` object (the picker's ready config or a
    // staged editor draft) sent verbatim, so a pick never falls back to a static default.
    Q_INVOKABLE bool addSource(const QString &kind, const QString &name = QString());
    Q_INVOKABLE bool addSourceKind(const QString &kind, const QString &name = QString());
    Q_INVOKABLE bool addSourceWithConfig(const QString &kind, const QString &sourceJson,
                                         const QString &name = QString());
    Q_INVOKABLE bool addSourceFromSource(const QString &kind, const QString &sourceText,
                                         const QString &name = QString());
    Q_INVOKABLE bool addSourceJson(int scene, const QString &itemJson);
    Q_INVOKABLE bool removeSource(qulonglong id);
    Q_INVOKABLE bool renameSource(qulonglong id, const QString &name);
    Q_INVOKABLE bool moveSource(qulonglong id, int index);
    Q_INVOKABLE bool setSourceVisible(qulonglong id, bool visible);
    // Locks a source against moving/resizing in the editor (OBS parity). The model has carried
    // `locked` since OBS import; this is the first way to set it.
    Q_INVOKABLE bool setSourceLocked(qulonglong id, bool locked);
    // Scene groups. `setSourceParent` is ferrous_source_set_parent: `parentId` 0 = top level,
    // `keepVisual` rewrites the placement so the picture does not move (what a drag wants). A
    // refusal (cycle, depth, not a group, other scene) returns false with the engine's text in
    // `lastError`. `setSourceCollapsed` persists the row's chevron through the item patch.
    Q_INVOKABLE bool setSourceParent(qulonglong id, qulonglong parentId, bool keepVisual = true);
    Q_INVOKABLE bool setSourceCollapsed(qulonglong id, bool collapsed);
    // An empty group at (x, y) in the active scene (uniform scale 1).
    Q_INVOKABLE bool addGroup(double x, double y, const QString &name = QString());
    // Group-selected: one new group at the members' bounding-box origin, then set_parent(member,
    // group, keep_visual) per id, as ONE queued mutation (a retry resumes, never adds twice).
    // `lastGroupId` is the new group afterwards.
    Q_INVOKABLE bool groupSources(const QVariantList &ids, const QString &name = QString());
    // Ungroup: set_parent(child, 0, keep_visual) for each direct child, then remove the group.
    Q_INVOKABLE bool ungroupSource(qulonglong groupId);
    // The programme canvas in pixels ("width"/"height") from the engine's video settings.
    Q_INVOKABLE QVariantMap canvasSize();
    Q_INVOKABLE bool setSourceTransform(qulonglong id, double x, double y, double scale,
                                        double opacity);
    Q_INVOKABLE bool updateSourceJson(qulonglong id, const QString &itemJson);
    // Replaces the whole `source` object in one ferrous_source_update_json call, then re-reads the
    // collection so the editor displays what the engine stored (read-back).
    Q_INVOKABLE bool applySourceConfig(qulonglong id, const QString &sourceText);
    // The stored `source` object of one item as raw JSON text ({} when absent). Never re-serialised
    // through a number type, so a 64-bit adapter LUID survives.
    Q_INVOKABLE QString sourceConfig(qulonglong id) const;
    // The catalog entry for one kind ({} when the catalog does not describe it).
    Q_INVOKABLE QVariantMap kindInfo(const QString &kind) const;
    // The kind's complete default config as JSON text ({} when unknown).
    Q_INVOKABLE QString sourceDefaultJson(const QString &kind) const;
    // Pure field adapter: sets one field in a `source` text, converts the widget value to the
    // model shape (BGRA colour, [bgra,width] outline, null size/fps) and removes the field's
    // id_field, if it has one. Returns the new source text; QML holds no config logic.
    Q_INVOKABLE QString editSourceField(const QString &sourceText, const QString &kind,
                                        const QString &field, const QVariant &value) const;
    // Re-parses the catalog. Cheap and pure; called when the engine becomes ready.
    Q_INVOKABLE bool refreshSourceCatalog();
    // Asks a worker to enumerate the named lists (`monitors`, `windows`, `cameras`, `audio`,
    // `obs_plugins`). Call when a picker opens or the user presses Refresh, never at launch.
    Q_INVOKABLE void refreshDeviceLists(const QStringList &names);
    // The explicit Refresh: drops the list's cache first where the ABI has one (the OBS plugin
    // type scan). Every other list behaves exactly like refreshDeviceLists.
    Q_INVOKABLE void rescanChoices(const QString &source);
    // Whether the enumeration behind a field's `source` exists in this build. Add Source marks a
    // kind whose pick field cannot be filled `unavailable` instead of opening an empty picker.
    Q_INVOKABLE bool choiceSourceAvailable(const QString &source) const;
    // The rows a field's `source` names (`monitors`, `windows`, `cameras`, `audio_inputs`,
    // `audio_outputs`, `scenes`, `collection_items`, `windows.process_name`) as
    // {key,label,detail,value,sourceText}. Display keys live here, not in QML.
    Q_INVOKABLE QVariantList choicesFor(const QString &source) const;
    // Requests whatever enumeration backs a field's `source`.
    Q_INVOKABLE void refreshChoices(const QString &source);
    // Recomputes `sourceStates` (ferrous_source_info per row): opening/live/error/synthetic.
    Q_INVOKABLE void refreshSourceStates();
    // --verify only: replace the catalog or the enumerated lists with a fixture, so a new kind or
    // a two-monitor/two-camera machine can be proven without one. Never called by the normal shell.
    Q_INVOKABLE bool injectSourceCatalogForVerify(const QString &json);
    Q_INVOKABLE bool injectDeviceListsForVerify(const QString &json);

    // ---- OBS plugin property form -------------------------------------------
    // Both ABI calls block (10 s / up to 20 s), so they run on the existing thread-pool worker,
    // serialised against reset() by m_engineCallMutex. One request in flight per item; a request
    // issued while one is in flight supersedes it, its reply is dropped, and exactly one fresh
    // request follows — a second edit never applies a stale tree.
    //
    // The reply is the ABI envelope, unchanged:
    // {"ok","state":"running"|"not_running"|"error","properties":[...],"settings":{},
    //  "error":null|"text","timed_out":bool,"host_pid":null|N} (+ "updated" for a click).
    Q_INVOKABLE void requestObsProperties(qulonglong id);
    Q_INVOKABLE void clickObsProperty(qulonglong id, const QString &name);
    // Writes ONE changed setting through the existing source update. `settings` is a JSON string
    // in the model, so the patch is `{name: value}` as a string: the OBS host merges it onto the
    // settings the source already holds (hidden keys keep their values). Then asks for a fresh
    // tree once the source worker has had time to apply it.
    Q_INVOKABLE bool writeObsSetting(qulonglong id, const QString &name, const QVariant &value);
    // The JSON object the last writeObsSetting sent for `id` ("" before the first write).
    Q_INVOKABLE QString lastObsPatch(qulonglong id) const;
    // ferrous_source_retry: the M1 request, not a state change. Any known id returns OK.
    Q_INVOKABLE qint32 retrySource(qulonglong id);
    // Requests the OBS plugin source types. `rescan` drops the ABI cache first (the picker's
    // Refresh); a plain request answers a cached ready list and never starts a second host.
    Q_INVOKABLE void refreshObsTypes(bool rescan = false);

    // --verify only: fixtures instead of a host. `injectObsTypesForVerify` feeds the type list,
    // `injectObsPropertiesForVerify` the tree a request answers, `injectObsClickReplyForVerify`
    // the click reply (recorded as a click and delivered with its `updated` flag), and
    // `setObsVerifyDelay` holds delivery so a superseding request can be proven. `obsReport` is
    // the per-item tally: {requests, clicks, clickNames, applied, superseded, lastPatch}.
    Q_INVOKABLE bool injectObsTypesForVerify(const QString &json);
    Q_INVOKABLE bool injectObsPropertiesForVerify(qulonglong id, const QString &json);
    Q_INVOKABLE bool injectObsClickReplyForVerify(qulonglong id, const QString &json);
    Q_INVOKABLE void setObsVerifyDelay(int ms);
    Q_INVOKABLE void clearObsVerifyFixtures();
    Q_INVOKABLE QString obsReport(qulonglong id) const;
    Q_INVOKABLE QString lastObsTree(qulonglong id) const;

    // ferrous_source_info() as JSON: {id, ok, code, width, height, error}.
    Q_INVOKABLE QString sourceInfo(qulonglong id);
    // Write collectionJson() to `path` atomically (the FFI cannot save: no path).
    Q_INVOKABLE bool saveCollectionTo(const QString &path);

    // Replace the live collection with a `ferrous_engine_set_collection`
    // document (the OBS import wizard uses this after the person confirms the
    // preview). Nothing is written unless the caller invokes it. A busy/again
    // answer is retried through a short single-shot timer; the result is in
    // collectionStatus(). Returns false when the engine or the export is absent.
    Q_INVOKABLE bool setCollectionJson(const QString &json);

    // ---- Engine shared preview (production preview path) -------------------
    // These wrappers are thread-safe: the scene-graph render thread calls
    // acquire/release directly while the GUI thread probes support and enables
    // the ring. The engine handle is destroyed under the same mutex, so a
    // re-scan can never invalidate a pointer mid-call.
    bool previewSharedResolved() const;
    int previewSharedSupported();
    int previewSharedEnable(quint32 width, quint32 height, quint32 format);
    int previewSharedDisable();
    int previewSharedAcquire(FerrousSharedPreview *out);
    int previewSharedRelease(quint64 generation);
    // The GUI tick's release: the same call, but it never waits longer than `timeoutMs` for
    // m_engineMutex and answers FERROUS_E_BUSY instead of queueing behind another thread (0 =
    // do not wait at all). The tick retries on its next 16 ms pass, so a busy answer is never a
    // lost release. The scene-graph render thread keeps the unbounded call: it is the side the
    // engine is waiting on, and it must not give up.
    int previewSharedReleaseBounded(quint64 generation, int timeoutMs);

    // ---- Target-named shared preview (docs/PLAN-STUDIO-RENDER.md §5) --------
    // The calls above stay "program". These name the target and are what the
    // Vertical dock uses (`"vertical"`). Release stays the generation-scoped
    // call above: generations are process-unique across targets.
    //
    // Same locking as the calls above: safe from the scene-graph render thread
    // while the GUI thread probes/enables, and the handle cannot be destroyed
    // mid-call.
    bool previewSharedTargetResolved() const;
    int previewSharedEnableTarget(const QString &target, quint32 width, quint32 height,
                                  quint32 format);
    int previewSharedDisableTarget(const QString &target);
    int previewSharedAcquireTarget(const QString &target, FerrousSharedPreview *out);

    // ---- Program ring ownership (projector output, docs/wip/ui-parity/PROJECTOR-OUTPUT.md) ----
    // The engine serves one ring per target, and more than one shell window can draw the program
    // ring (the Preview dock, every open program projector, and the Multiview dock's live grid).
    // The request is therefore owned by a set of consumers: the first owner enables the ring, the
    // last one disables it, and an owner that stops drawing withdraws only its own interest.
    // Without this, closing a projector would turn off the ring the Preview dock is still drawing
    // (and a hidden pane would starve a projector).
    //
    // The ring's `consumers` is a property of the *ring*: every window that may hold a lease at
    // the same time needs a fence of its own, or two windows share one (the engine hands out the
    // consumer index from the live lease count, `acquire_shared_target`, and a generation whose N
    // consumers are all leased refuses the N+1th with FERROUS_E_AGAIN). So an owner asks for the
    // count it needs: the projector controller for its open windows plus this dock, the Preview
    // pane for its painting + prefetched lease (kPreviewPaneConsumers, AUDIT-PREVIEW C1), and the
    // multiview grid for its single lease (kMultiviewConsumers). A join adds the joining owner's
    // requirement to what the live generation already serves and never lowers it; a join that
    // needs more reshapes the generation once.
    enum ProgramRingOwner {
        PreviewPaneRing = 0,
        ProjectorRing = 1,
        // The multiview dock's live grid (T0, docs/wip/perf/MULTIVIEW-DESIGN.md §4.1): the dock
        // draws the programme picture per tile straight from this ring, one texture with one quad
        // per tile, so it holds exactly ONE lease. It is a third owner, not a second Preview pane:
        // it must never inherit the pane's two-consumer floor (its lease does not span a frame
        // boundary - it is taken in the sync and closed by that frame's afterFrameEnd).
        MultiviewRing = 2,
    };

    // The engine's cap on leases per generation (ferrous-render `MAX_CONSUMERS`). The shell must
    // never ask for more: the acquire that finds all of them leased answers FERROUS_E_AGAIN. One
    // Preview pane (2) + projectors (N) + the multiview grid (1) can exceed it; this cap is the
    // design constraint (MULTIVIEW-DESIGN.md §4.1) and the excess acquire is answered E_AGAIN,
    // which every consumer already treats as "keep the last picture, ask again next tick".
    static constexpr quint32 kMaxConsumers = 4;

    // What the Preview pane needs while it draws the program ring: its lease now spans a frame
    // boundary (the prefetched frame is taken at afterFrameEnd and sampled by the next present), so
    // an acquire can land while that one is still open - this pane's own next prefetch after a
    // stall or a skipped present, or a projector sharing the ring. At one consumer those answer
    // FERROUS_E_AGAIN and the picture stops advancing (PREVIEW-CADENCE-ATTEMPT.md, attempt 2).
    // `textureitem.cpp` `acquireEngineFrame` is where that lifetime comes from.
    static constexpr quint32 kPreviewPaneConsumers = 2;

    // What the multiview grid needs: one lease for the whole dock. The grid is one texture with N
    // quads, acquired once per painted frame in the scene-graph sync and finished by that frame's
    // afterFrameEnd, so no second lease can ever be open beside it (the pane's prefetch is what
    // makes *its* floor two). Asking for more here would shrink the pool the projectors draw from.
    static constexpr quint32 kMultiviewConsumers = 1;

    int previewSharedEnableFor(ProgramRingOwner owner, quint32 width, quint32 height,
                               quint32 format, quint32 consumers = 1);
    int previewSharedDisableFor(ProgramRingOwner owner);
    // Forces a fresh generation (stall recovery): disable then enable, whatever the other owners
    // hold. Used by the 4 s stall path, which is what the plain calls did before owners existed.
    int previewSharedReRequestFor(ProgramRingOwner owner, quint32 width, quint32 height,
                                  quint32 format, quint32 consumers = 1);
    // Whether any shell consumer wants the program ring, and how many do (diagnostics/verify).
    Q_INVOKABLE bool programRingWanted();
    Q_INVOKABLE int programRingOwnerCount();
    // The count an owner's request is actually made with: its own ask, raised to that owner's
    // requirement (the Preview pane cannot prefetch without its second lease) and clamped to the
    // engine's cap. Never lower than 1, so a stale ask cannot withdraw the ring's fence set.
    static quint32 ringConsumersFor(ProgramRingOwner owner, quint32 asked);

    // ---- Multiview grid ownership (T0, docs/wip/perf/MULTIVIEW-DESIGN.md §4.1) ------------
    // The Multiview dock samples the programme ring the compositor is *already* publishing: no new
    // target, no compose, no copy, no read-back. These two calls are the whole engine surface the
    // grid needs. `enable` joins the owner set (the first owner enables the ring) and raises the
    // generation's fence count by the one lease the grid holds; `disable` withdraws only that
    // interest, leaving a ring the Preview dock or a projector still draws untouched. Both are
    // idempotent; the grid calls them on a visibility transition, never per frame.
    Q_INVOKABLE int previewSharedEnableMultiview();
    Q_INVOKABLE int previewSharedDisableMultiview();

    // ---- Filters A/B preview target (FILTERS-AB §5 step 6, §10) --------------------------------
    // The A/B pane draws the engine's `preview` shared-ring target (the engine composes the
    // compared item alone there), not the program ring. One item, one lease per painted frame taken
    // in the scene-graph sync and closed by that frame's afterFrameEnd, so the target needs exactly
    // ONE consumer - the studio/vertical panes' rule, not the Preview dock's two-lease prefetch.
    //
    // The owner bit is a set of its own, not ProgramRingOwner: the program ring's owner count is
    // evidence for *that* ring's consumers and an input to the multiview stall path, so a
    // preview-ring owner must not appear in it. Studio mode's Preview dock is the target's other
    // shell owner; it still enables/withdraws through previewSharedEnableTarget/DisableTarget
    // (StudioBridge), so this registry counts what this lane registers. The first owner enables the
    // target at 30 fps with one fence, a repeat join is idempotent, and a withdraw disables it when
    // this registry is empty - whichever side still wants the ring re-enables it from its own tick.
    enum PreviewTargetOwner {
        FilterAbPane = 0,
    };
    static constexpr quint32 kFilterPreviewConsumers = 1;
    Q_INVOKABLE int previewSharedEnableFilterPreview();
    Q_INVOKABLE int previewSharedDisableFilterPreview();
    // How many shell owners this registry knows on the "preview" target (0 or 1 today).
    Q_INVOKABLE int filterPreviewRingOwnerCount();
    // Creates the A/B picture item (ui-qt/filterpreviewitem.h) for the filters panel's frame,
    // parented to `parent` and kept at its size. The panel drives it with `visible` (comparison
    // live and dock on screen) and `expectedGeneration`
    // (FiltersBridge::filterPreviewRingGeneration) and reads `active` / `hasFrame` / `stateText` /
    // `frameSize` / `ringGeneration`. Not a QML type, so no QML module registration is added for
    // one dock (the multiview grid's rule). Null when `parent` is not a QQuickItem.
    Q_INVOKABLE QObject *createFilterPreviewItem(QObject *parent);

    // Creates the live grid item for the Multiview dock (ui-qt/multiviewtextureitem.h), parented
    // to `parent` (the dock's preview canvas) and kept at its size. QML cannot instantiate a C++
    // QQuickItem that has no QML module registration, and this change registers no new QML type
    // for one dock, so the panel gets its item from here. The caller drives it with `tiles`
    // (the geometry rows: x/y/width/height, destX/destY/destWidth/destHeight, u0..v1),
    // `sheetWidth`/`sheetHeight` (the coordinate space of those rects) and reads `hasFrame` /
    // `stateText`. Returns null when `parent` is not a QQuickItem.
    Q_INVOKABLE QObject *createMultiviewGridItem(QObject *parent);

    // Tells the engine which CPU preview canvases the shell still reads.
    // `ferrous_preview_set_config` runs the 1280-px compose pass, the BGRA
    // read-back and the frame notification for every enabled canvas, every
    // frame (preview.rs:131-138, engine lib.rs:3827-3828). The Qt pane draws
    // the shared D3D12 ring instead, so the shell turns both canvases off while
    // the ring is the source and restores them before a fallback could read the
    // CPU frames. Returns FERROUS_E_UNSUPPORTED when the DLL predates the call.
    int previewSetConfig(bool main, bool vertical, quint32 widthPx = 1280,
                         quint32 verticalWidthPx = 720, quint32 maxFps = 0);
    bool previewConfigResolved() const { return m_previewSetConfig != nullptr; }

    // ---- Studio mode (docs/PLAN-STUDIO-RENDER.md, docs/wip/ui-parity/STUDIO-MODE.md) --------
    // Four additive exports the engine already ships; an older ferrous_ffi.dll leaves them
    // unresolved and StudioBridge keeps studio mode off with a reason instead of failing.
    // `ferrous_studio_state_json` uses try_lock in the engine (safe on the GUI thread) and is
    // polled at 2 Hz by StudioBridge, never per frame. Writes are the engine's own state machine;
    // the shell never invents an enabled/preview pair.
    bool studioFfiAvailable() const;
    qint32 studioStateJson(QString *json);
    qint32 studioSetEnabled(bool enabled);
    qint32 sceneSetPreview(const QString &name);
    qint32 studioTrigger();

    // Changes on every probe()/reset(); lets consumers notice a new engine.
    quint64 engineEpoch() const { return m_engineEpoch; }

    // Re-run discovery: destroys the current engine, reloads the DLL, verifies
    // the ABI and creates a fresh engine. Exposed as the status-bar Re-scan.
    // destroy() joins an in-flight async start/apply before returning.
    Q_INVOKABLE void probe();

    // ---- Stream output hand-off (TikTok LIVE) -----------------------------
    // True when the loaded ferrous_ffi.dll exports both stream entry points.
    // A shell built before the output slice reports false and the TikTok dock
    // shows "output FFI not wired" instead of dropping the credentials.
    bool streamOutputAvailable() const;

    // Queue a stream start with a per-session server/key. The key is copied
    // into the FFI's session JSON and wiped from this thread's buffer; it is
    // never logged or exposed as a property. Returns false (with `error`) when
    // the engine is not running or the entry point is missing.
    bool startStreamWithCredentials(const QString &server, const QByteArray &key,
                                    QString *error);
    void stopStream();

    // ---- Outputs (record / stream / replay / virtual camera) --------------
    // Thin wrappers over the output ABI. Every start returns FERROUS_OK when the
    // request was *queued*; completion arrives as FERROUS_EV_OUTPUT_* through
    // the existing 50 Hz event pump (`outputEvent`). ControlsBridge owns the
    // pending state and the 4 Hz snapshot poll; nothing here waits.
    bool outputFfiAvailable() const;
    qint32 recordStart(QString *outPath);
    void recordStop();
    qint32 streamStartJson(const QString &sessionJson);
    qint32 replayStart();
    void replayStop();
    qint32 replaySave(QString *outPath);
    qint32 vcamStart();
    void vcamStop();
    qint32 outputsJson(QString *json);
    // Forgets one running Ferrous Link receiver's quality window. `idOrName` is
    // a scene item id ("7") or its name; the engine matches either and leaves
    // the receiver and its lifetime counters running. Optional export: an older
    // ferrous_ffi.dll returns FERROUS_E_NOT_RUNNING and the panel says so.
    qint32 linkQualityReset(const QString &idOrName);
    bool linkQualityResetAvailable() const { return m_linkQualityReset != nullptr; }
    // Last FFI/thread error as text; "no error" when the thread slot is empty.
    QString ffiError() const;

    // ---- Stats / Performance docks ---------------------------------------
    // `ferrous_engine_stats_json` is a non-blocking `try_lock` snapshot (GPU
    // time/wait/stalls, lagged frames, pipeline counters, destinations and the
    // 1 Hz system sample). `ferrous_engine_set_system_monitor` gates the system
    // sampler and reports FERROUS_E_BUSY while a synchronous command owns the
    // engine; the caller retries on its next tick. Both are optional exports so
    // the shell still runs against a pre-stats DLL.
    bool statsFfiAvailable() const;
    qint32 statsJson(QString *json);

    // Fold the `gpu` object of a stats document into `gpuAvailable`/`gpuEpoch`/
    // ... and emit gpuChanged() when something moved. Returns true when the
    // document carried a `gpu` object. This is the one parser: the 1 Hz status
    // poll (below), StatsBridge's 250 ms sample and the --verify injection all
    // call it, so they cannot disagree. A document without `gpu` (older engine)
    // clears `gpuAvailable` and the recovering flag, which keeps the banner
    // quiet instead of pinning it on.
    Q_INVOKABLE bool ingestStatsJson(const QString &statsJson);
    // Existing 1 Hz EngineBridge cadence: fetch a stats document only when the
    // Stats dock's own sample is older than ~1 s (it calls ingestStatsJson with
    // the document it already fetched). No new timer, no second poll rate.
    void pollGpuStats();

    // --verify only: feed a synthetic document through the same parser while
    // the live poll is held (so an engine sample cannot overwrite the injected
    // state between two verify ticks). Never called by the normal shell.
    Q_INVOKABLE bool injectStatsJsonForVerify(const QString &statsJson);
    Q_INVOKABLE void setGpuStatsVerifyHold(bool hold);
    qint32 setSystemMonitor(bool active);
    // `ferrous_engine_set_gpu_timestamps` / `ferrous_engine_gpu_timestamps`:
    // GPU pass timestamps are opt-in and cost one resolve/copy/map per composed
    // frame. The Stats/Performance gate turns them on with the first dock and
    // off with the last, exactly like the system sampler. Optional exports; a
    // pre-timestamps DLL leaves `gpu_ms` null.
    bool gpuTimestampFfiAvailable() const;
    qint32 setGpuTimestamps(bool active);
    qint32 gpuTimestamps();

    // ---- Audio mixer (single meter consumer lives in MixerBridge) ---------
    // The opaque engine handle (null before create and after destroy). Everything audio
    // normally goes through the typed wrappers below; MixerBridge needs the raw pointer for the
    // one audio export that this bridge does not wrap (`ferrous_audio_set_master_monitor`,
    // resolved against the same already-loaded DLL), and it may only call it from the GUI thread
    // while `running()` is true, exactly like the wrappers do.
    FerrousEngine *audioHandle() const { return m_engine; }
    // `audioSnapshot` is the only entry point that calls the destructive
    // ferrous_audio_snapshot; use it from one timer. It grows its own strip
    // buffer and re-polls when the channel count exceeds the capacity, as the
    // ABI requires. ferrous_audio_levels / _master_levels are intentionally
    // never resolved: they are tooling-only and would split the signal.
    bool audioFfiAvailable() const;
    qint32 audioSnapshot(QVector<FerrousAudioStrip> *strips, FerrousAudioLevels *master);
    qint32 audioStateJson(QString *json);
    qint32 audioSetVolume(const QString &id, float volume);
    qint32 audioSetMuted(const QString &id, bool muted);
    qint32 audioSetTracks(const QString &id, quint32 mask);
    qint32 audioSetMonitor(const QString &id, quint8 mode);
    qint32 audioSetDelayMs(const QString &id, quint32 delayMs);
    qint32 audioSetSolo(const QString &id, bool solo);
    qint32 audioSetMasterVolume(float volume);
    qint32 audioSetMasterMute(bool muted);
    bool audioSoloFfiAvailable() const { return m_audioSetSolo != nullptr; }
    bool audioMasterVolumeFfiAvailable() const { return m_audioSetMasterVolume != nullptr; }
    bool audioMasterMuteFfiAvailable() const { return m_audioSetMasterMute != nullptr; }
    bool audioDeviceFfiAvailable() const { return m_audioSetDevice != nullptr; }
    // Device enumeration blocks on the OS, so it runs on the thread pool and
    // reports through audioDevicesLoaded().
    void requestAudioDevices();
    // `ferrous_audio_set_device` opens the new stream before dropping the old
    // one, so a driver can take up to the ABI's 5 s timeout. It therefore runs
    // on the thread pool and reports through audioDeviceSwitchFinished(); the
    // GUI thread only shows the pending state. A failed switch changes nothing
    // audible in the engine, so the caller keeps the previous device.
    void requestAudioDeviceSwitch(quint8 kind, const QString &id);
    // Worker-thread only: serialised against reset()'s destroy, so the captured
    // handle cannot be freed mid-call. Returns FERROUS_E_NOT_RUNNING when the
    // engine went away first.
    qint32 audioSetDeviceBlocking(quint8 kind, const QString &id, QString *error);

    // ---- Loudness (non-destructive, separate from the meter snapshot) ------
    bool loudnessFfiAvailable() const;
    qint32 audioLoudness(quint32 track, FerrousAudioLoudness *out);
    qint32 audioMasterLoudness(FerrousAudioLoudness *out);
    qint32 audioLoudnessReset();
    qint32 audioLoudnessClockMs(quint64 *out);

    // `ferrous_engine_log_path`: the engine's rotating file log
    // (%LOCALAPPDATA%\Ferrous\logs\ferrous-studio.log, or FERROUS_LOG_DIR).
    // Empty when the export is missing or the call fails. The path is cached
    // after the first successful read; the diagnostics bundle passes it as
    // `log_path`. Non-const because it calls the FFI.
    QString logPath();

    // Pretty name for a FerrousCode, shared with the panel bridges.
    static QString codeName(qint32 code);

    // Queue a whole settings document through the async path (or apply it
    // synchronously on an old DLL). Malformed JSON is rejected immediately and
    // reported in lastError.
    Q_INVOKABLE void applySettingsAsync(const QString &json);

    // Startup instrumentation. main.cpp calls noteWindowShown() right after the
    // QML root is loaded and noteFirstFrame() from the first frameSwapped.
    void noteWindowShown();
    void noteFirstFrame(qint64 elapsedMs);

signals:
    void statusChanged();
    void eventsChanged();
    void collectionChanged();
    void sourceCatalogChanged();
    void deviceListsChanged();
    void sourceStatesChanged();
    // One OBS plugin property tree. `clicked` is true for a ferrous_obs_click_property reply
    // (whose JSON carries `updated`); the tree is the host's own, never a shell guess.
    void obsPropertiesLoaded(qulonglong id, const QString &json, bool clicked);
    // The folded `gpu` state moved (epoch, recovering, cpu_fallback, reason).
    void gpuChanged();
    // The main window's exposure changed (see previewExposed). Consumers withdraw their ring
    // request while false and re-request on true; emitted on the GUI thread.
    void previewExposureChanged(bool exposed);
    void eventLogged(const QString &kind, const QString &message, bool error);
    // FERROUS_EV_OUTPUT_STARTED / _STOPPED / _FAILED with subject_id ==
    // FERROUS_OUTPUT_STREAM.
    void streamOutputStopped();
    // Every output event (kind, FERROUS_OUTPUT_* subject, payload JSON). The
    // Controls panel consumes this instead of polling for transitions.
    void outputEvent(int kind, int subjectId, const QString &payloadJson);
    // Result of requestAudioDevices(): {"outputs":[…],"inputs":[…]}, or an error.
    void audioDevicesLoaded(const QString &json, const QString &error);
    // Result of requestAudioDeviceSwitch(). `ok` is false and `message` carries
    // the engine's own reason (which device is still in use, or that the
    // channel is silent because none was open) when the switch failed.
    void audioDeviceSwitchFinished(quint8 kind, const QString &id, bool ok, qint32 code,
                                   const QString &message);

private:
    using VersionStringFn = const char *(*)();
    using AbiVersionFn = quint32 (*)();
    using CreateFn = FerrousEngine *(*)();
    using StartAsyncFn = FerrousEngine *(*)();
    using DestroyFn = void (*)(FerrousEngine *);
    using ApplySettingsFn = qint32 (*)(FerrousEngine *, const char *);
    using ApplySettingsAsyncFn = qint32 (*)(FerrousEngine *, const char *);
    using SettingsJsonFn = qint32 (*)(FerrousEngine *, char **);
    using SetCollectionFn = qint32 (*)(FerrousEngine *, const char *);
    using CollectionJsonFn = qint32 (*)(FerrousEngine *, char **);
    using SceneCountFn = quint32 (*)(FerrousEngine *);
    using StatusJsonFn = qint32 (*)(FerrousEngine *, char **);
    using LastErrorFn = qint32 (*)(FerrousEngine *, char **);
    using RendererFn = qint32 (*)(FerrousEngine *, char **);
    using PollEventFn = int (*)(FerrousEngine *, FerrousEvent *);
    using StringFreeFn = void (*)(char *);
    using ThreadLastErrorFn = qint32 (*)(char *, size_t);
    using SceneAddFn = qint32 (*)(FerrousEngine *, const char *, quint32 *);
    using SceneRemoveFn = qint32 (*)(FerrousEngine *, quint32);
    using SceneRenameFn = qint32 (*)(FerrousEngine *, quint32, const char *);
    using SceneMoveFn = qint32 (*)(FerrousEngine *, quint32, quint32);
    using SceneSetCurrentFn = qint32 (*)(FerrousEngine *, quint32);
    using SourceAddFn = qint32 (*)(FerrousEngine *, quint32, const char *, quint64 *);
    using SourceUpdateFn = qint32 (*)(FerrousEngine *, quint64, const char *);
    using SourceRemoveFn = qint32 (*)(FerrousEngine *, quint64);
    using SourceMoveFn = qint32 (*)(FerrousEngine *, quint64, quint32, quint32);
    using SourceSetVisibleFn = qint32 (*)(FerrousEngine *, quint64, quint8);
    using SourceSetLockedFn = qint32 (*)(FerrousEngine *, quint64, quint8);
    using SourceSetParentFn = qint32 (*)(FerrousEngine *, quint64, quint64, quint8);
    using SourceInfoFn = qint32 (*)(FerrousEngine *, quint64, quint32 *, quint32 *, char **);
    using PreviewSharedSupportedFn = qint32 (*)(FerrousEngine *);
    using PreviewSharedEnableFn = qint32 (*)(FerrousEngine *,
                                             const FerrousSharedPreviewConfig *);
    using PreviewSharedDisableFn = qint32 (*)(FerrousEngine *);
    using PreviewSharedAcquireFn = qint32 (*)(FerrousEngine *, FerrousSharedPreview *);
    using PreviewSharedReleaseFn = qint32 (*)(FerrousEngine *, quint64);
    // Target-named variants ("program" | "preview" | "vertical", docs/PLAN-STUDIO-RENDER.md §5).
    // `preview` and `vertical` are additive exports: a DLL that predates them leaves these null.
    using PreviewSharedEnableTargetFn = qint32 (*)(FerrousEngine *, const char *,
                                                   const FerrousSharedPreviewConfig *);
    using PreviewSharedDisableTargetFn = qint32 (*)(FerrousEngine *, const char *);
    using PreviewSharedAcquireTargetFn = qint32 (*)(FerrousEngine *, const char *,
                                                    FerrousSharedPreview *);
    using PreviewSetConfigFn = qint32 (*)(FerrousEngine *, const FerrousPreviewConfig *);
    // Studio mode state (ferrous-ffi/src/studio.rs). Optional: an older DLL leaves these null.
    using StudioStateJsonFn = qint32 (*)(FerrousEngine *, char **);
    using StudioSetEnabledFn = qint32 (*)(FerrousEngine *, quint8);
    using SceneSetPreviewFn = qint32 (*)(FerrousEngine *, const char *);
    using StudioTriggerFn = qint32 (*)(FerrousEngine *);
    using StreamStartFn = qint32 (*)(FerrousEngine *, const char *);
    using StreamStopFn = void (*)(FerrousEngine *);
    using RecordStartFn = qint32 (*)(FerrousEngine *, char **);
    using RecordStopFn = void (*)(FerrousEngine *);
    using ReplayStartFn = qint32 (*)(FerrousEngine *);
    using ReplayStopFn = void (*)(FerrousEngine *);
    using ReplaySaveFn = qint32 (*)(FerrousEngine *, char **);
    using VcamStartFn = qint32 (*)(FerrousEngine *);
    using VcamStopFn = void (*)(FerrousEngine *);
    using OutputsJsonFn = qint32 (*)(FerrousEngine *, char **);
    using LinkQualityResetFn = qint32 (*)(FerrousEngine *, const char *);
    using StatsJsonFn = qint32 (*)(FerrousEngine *, char **);
    using SystemMonitorFn = qint32 (*)(FerrousEngine *, quint8);
    using GpuTimestampsSetFn = qint32 (*)(FerrousEngine *, quint8);
    using GpuTimestampsGetFn = qint32 (*)(FerrousEngine *);
    using AudioCountFn = quint32 (*)(FerrousEngine *);
    using AudioSnapshotFn = qint32 (*)(FerrousEngine *, FerrousAudioStrip *, quint32,
                                       quint32, quint32 *, FerrousAudioLevels *);
    using AudioSetVolumeFn = qint32 (*)(FerrousEngine *, const char *, float);
    using AudioSetMutedFn = qint32 (*)(FerrousEngine *, const char *, quint8);
    using AudioSetTracksFn = qint32 (*)(FerrousEngine *, const char *, quint32);
    using AudioSetMonitorFn = qint32 (*)(FerrousEngine *, const char *, quint8);
    using AudioSetDelayFn = qint32 (*)(FerrousEngine *, const char *, quint32);
    using AudioStateJsonFn = qint32 (*)(FerrousEngine *, char **);
    using AudioDevicesJsonFn = qint32 (*)(char **);
    using SourceKindsJsonFn = qint32 (*)(FerrousEngine *, char **);
    using CaptureListJsonFn = qint32 (*)(FerrousEngine *, char **);
    using ObsTypesJsonFn = qint32 (*)(FerrousEngine *, char **);
    using ObsTypesRefreshFn = qint32 (*)(FerrousEngine *);
    using ObsPropertiesJsonFn = qint32 (*)(FerrousEngine *, quint64, char **);
    using ObsClickPropertyFn = qint32 (*)(FerrousEngine *, quint64, const char *, char **);
    using SourceRetryFn = qint32 (*)(FerrousEngine *, quint64);
    using AudioSetDeviceFn = qint32 (*)(FerrousEngine *, quint8, const char *);
    using AudioSetSoloFn = qint32 (*)(FerrousEngine *, const char *, quint8);
    using AudioSetMasterVolumeFn = qint32 (*)(FerrousEngine *, float);
    using AudioSetMasterMuteFn = qint32 (*)(FerrousEngine *, bool);
    using AudioLoudnessFn = qint32 (*)(FerrousEngine *, quint32, FerrousAudioLoudness *);
    using AudioMasterLoudnessFn = qint32 (*)(FerrousEngine *, FerrousAudioLoudness *);
    using AudioLoudnessResetFn = qint32 (*)(FerrousEngine *);
    using AudioLoudnessClockFn = qint32 (*)(FerrousEngine *, quint64 *);
    using EngineLogPathFn = qint32 (*)(FerrousEngine *, char **);

    void reset();
    void fail(const QString &status, const QString &detail);
    void startEngine();
    void beginSettingsApply();
    void applyDefaultCollection();
    void applyStartupCollection();
    void noteCollectionCurrent();
    bool applyPendingCollectionSet();
    QString prepareSettingsDocument(bool *needsRetry = nullptr);
    void refreshStatus();
    void updateStatus();
    void pollEvents();
    void handleEvent(const FerrousEvent &event, const QString &payload);
    void onAudioDevicesLoaded(const QString &json, const QString &error);
    // Worker-thread result of refreshDeviceLists(): one parsed list per call.
    void onDeviceListLoaded(const QString &name, const QString &json, const QString &error);
    // Worker-thread only: serialised against reset()'s destroy, like audioSetDeviceBlocking.
    // `which`: 0 monitors, 1 windows, 2 cameras.
    bool captureListBlocking(int which, QString *json, QString *error);
    // Worker-thread only: the OBS type scan (blocks up to the host start + 10 s).
    bool obsTypesBlocking(bool rescan, QString *json, QString *error);
    // Worker-thread result of refreshObsTypes().
    void onObsTypesLoaded(const QString &json, const QString &error);
    // Worker-thread only: one plugin property / click request (blocks 10 s / 20 s).
    QString obsPropertiesBlocking(qulonglong id, bool useFixture, const QString &fixture,
                                  bool click, const QString &name);
    // Parses a type-list snapshot into obsHost/obsTypes.
    void applyObsTypesSnapshot(const QString &json);
    // Starts the one in-flight request for an id and its mode.
    void startObsRequest(qulonglong id, quint64 serial, bool click, const QString &name);
    // GUI-thread arrival of one reply (drops it when a newer request superseded it).
    void onObsReplyArrived(qulonglong id, quint64 serial, const QString &json, bool click);
    // The rows choicesFor("obs_plugins") builds from obsTypes.
    QVariantList obsChoiceRows() const;
    // True while `source` names a list the loaded DLL can fill.
    bool choiceSourceExists(const QString &source) const;
    // One row's state: size/error from ferrous_source_info plus the kind's synthetic flag.
    QVariantMap sourceStateFor(qulonglong id, const QString &kind) const;
    void appendEventLog(const QString &kind, const QString &message, bool error);
    QString engineError() const;
    QString threadError() const;

    // One parser for the stats `gpu` object: ingestStatsJson (live) and
    // injectStatsJsonForVerify (verify) both end here.
    bool applyStatsGpu(const QString &statsJson);

    // Collection helpers. Mutations that hit FERROUS_E_BUSY/_AGAIN are queued
    // and retried (short 120 ms timer) instead of failing the UI; commands stay
    // in submission order.
    bool enqueueMutation(const QString &label, const std::function<qint32()> &operation);
    void processMutations();
    void scheduleCollectionRefresh();
    static QVariantList buildSourceTree(QVariantList &flat);
    void recordMutationError(const QString &label, qint32 code);
    QString kindLabelFromCatalog(const QString &kind);
    QVariantMap catalogEntry(const QString &kind) const;

    QLibrary *m_library = nullptr;
    VersionStringFn m_versionString = nullptr;
    AbiVersionFn m_abiVersion = nullptr;
    CreateFn m_create = nullptr;
    StartAsyncFn m_startAsync = nullptr;
    DestroyFn m_destroy = nullptr;
    ApplySettingsFn m_applySettings = nullptr;
    ApplySettingsAsyncFn m_applySettingsAsync = nullptr;
    SettingsJsonFn m_settingsJson = nullptr;
    SetCollectionFn m_setCollection = nullptr;
    CollectionJsonFn m_collectionJson = nullptr;
    SceneCountFn m_sceneCountFn = nullptr;
    StatusJsonFn m_statusJsonFn = nullptr;
    LastErrorFn m_lastErrorFn = nullptr;
    RendererFn m_rendererFn = nullptr;
    PollEventFn m_pollEvent = nullptr;
    StringFreeFn m_stringFree = nullptr;
    ThreadLastErrorFn m_threadLastError = nullptr;
    SceneAddFn m_sceneAdd = nullptr;
    SceneRemoveFn m_sceneRemove = nullptr;
    SceneRenameFn m_sceneRename = nullptr;
    SceneMoveFn m_sceneMove = nullptr;
    SceneSetCurrentFn m_sceneSetCurrent = nullptr;
    SourceAddFn m_sourceAdd = nullptr;
    SourceUpdateFn m_sourceUpdate = nullptr;
    SourceRemoveFn m_sourceRemove = nullptr;
    SourceMoveFn m_sourceMove = nullptr;
    SourceSetVisibleFn m_sourceSetVisible = nullptr;
    SourceSetLockedFn m_sourceSetLocked = nullptr;
    SourceSetParentFn m_sourceSetParent = nullptr;
    SourceInfoFn m_sourceInfoFn = nullptr;
    SourceKindsJsonFn m_sourceKindsFn = nullptr;
    CaptureListJsonFn m_monitorsFn = nullptr;
    CaptureListJsonFn m_captureWindowsFn = nullptr;
    CaptureListJsonFn m_camerasFn = nullptr;
    ObsTypesJsonFn m_obsTypesFn = nullptr;
    ObsTypesRefreshFn m_obsTypesRefreshFn = nullptr;
    ObsPropertiesJsonFn m_obsPropertiesFn = nullptr;
    ObsClickPropertyFn m_obsClickFn = nullptr;
    SourceRetryFn m_sourceRetryFn = nullptr;
    PreviewSharedSupportedFn m_previewSupported = nullptr;
    PreviewSharedEnableFn m_previewEnable = nullptr;
    PreviewSharedDisableFn m_previewDisable = nullptr;
    PreviewSharedAcquireFn m_previewAcquire = nullptr;
    PreviewSharedReleaseFn m_previewRelease = nullptr;
    PreviewSharedEnableTargetFn m_previewEnableTarget = nullptr;
    PreviewSharedDisableTargetFn m_previewDisableTarget = nullptr;
    PreviewSharedAcquireTargetFn m_previewAcquireTarget = nullptr;
    PreviewSetConfigFn m_previewSetConfig = nullptr;
    StudioStateJsonFn m_studioStateJson = nullptr;
    StudioSetEnabledFn m_studioSetEnabled = nullptr;
    SceneSetPreviewFn m_sceneSetPreview = nullptr;
    StudioTriggerFn m_studioTrigger = nullptr;
    StreamStartFn m_streamStart = nullptr;
    StreamStopFn m_streamStop = nullptr;
    RecordStartFn m_recordStart = nullptr;
    RecordStopFn m_recordStop = nullptr;
    ReplayStartFn m_replayStart = nullptr;
    ReplayStopFn m_replayStop = nullptr;
    ReplaySaveFn m_replaySave = nullptr;
    VcamStartFn m_vcamStart = nullptr;
    VcamStopFn m_vcamStop = nullptr;
    OutputsJsonFn m_outputsJson = nullptr;
    LinkQualityResetFn m_linkQualityReset = nullptr;
    StatsJsonFn m_statsJson = nullptr;
    SystemMonitorFn m_systemMonitor = nullptr;
    GpuTimestampsSetFn m_setGpuTimestamps = nullptr;
    GpuTimestampsGetFn m_getGpuTimestamps = nullptr;
    AudioCountFn m_audioCount = nullptr;
    AudioSnapshotFn m_audioSnapshot = nullptr;
    AudioSetVolumeFn m_audioSetVolume = nullptr;
    AudioSetMutedFn m_audioSetMuted = nullptr;
    AudioSetTracksFn m_audioSetTracks = nullptr;
    AudioSetMonitorFn m_audioSetMonitor = nullptr;
    AudioSetDelayFn m_audioSetDelay = nullptr;
    AudioStateJsonFn m_audioStateJson = nullptr;
    AudioDevicesJsonFn m_audioDevicesJson = nullptr;
    AudioSetDeviceFn m_audioSetDevice = nullptr;
    AudioSetSoloFn m_audioSetSolo = nullptr;
    AudioSetMasterVolumeFn m_audioSetMasterVolume = nullptr;
    AudioSetMasterMuteFn m_audioSetMasterMute = nullptr;
    AudioLoudnessFn m_audioLoudness = nullptr;
    AudioMasterLoudnessFn m_audioMasterLoudness = nullptr;
    AudioLoudnessResetFn m_audioLoudnessReset = nullptr;
    AudioLoudnessClockFn m_audioLoudnessClock = nullptr;
    EngineLogPathFn m_engineLogPathFn = nullptr;
    // Serialises a long audio call (device switch) against reset()'s destroy.
    // Deliberately separate from m_engineMutex: that one is taken per preview
    // frame by the scene-graph render thread and must never wait 5 s.
    mutable QMutex m_engineCallMutex;
    QString m_engineLogPath;
    bool m_engineLogPathRead = false;
    // Snapshot buffer owned by the bridge. Starts at 16 and only grows; the
    // snapshot stride is sizeof(FerrousAudioStrip).
    QVector<FerrousAudioStrip> m_strips;
    bool m_audioDevicesPending = false;

    // Serialises engine-handle use against destroy()/probe() on the GUI thread.
    mutable QMutex m_engineMutex;
    // True while reset() holds m_engineMutex and m_destroy joins the render thread.
    // previewSharedAcquire/Release refuse instead of blocking on the held mutex. The longest hold
    // is a preview FFI call, which itself never waits on the engine (the FFI answers FERROUS_E_BUSY
    // from a try_lock); the GUI tick still uses previewSharedReleaseBounded so a future long hold
    // there cannot freeze the window.
    std::atomic<bool> m_engineDestroying{false};
    quint64 m_engineEpoch = 0;
    // Bit per ProgramRingOwner; reset with the engine handle (a new handle has no ring).
    unsigned m_programRingOwners = 0;
    // Bit per PreviewTargetOwner (the "preview" target, whose own ring studio mode and the A/B pane
    // share). Reset with the engine handle like the program-ring set, and deliberately separate:
    // programRingOwnerCount() must not see a ring the program does not draw.
    unsigned m_filterPreviewOwners = 0;
    // Every owner's own peak lease count (its `ask`), so the ring can be sized to the sum of the
    // owners currently on it instead of the old max(one ask). Zeroed when an owner withdraws; the
    // served count is deliberately not shrunk (a reshape on every close would rebuild the
    // generation for the windows that stay).
    static constexpr unsigned kProgramRingOwnerCount = 3;
    quint32 m_programRingAsks[kProgramRingOwnerCount] = {};
    // What the current generation was enabled with. A later owner that needs more concurrent
    // leases raises the count once (the engine reshapes the generation); a join that needs no more
    // than the shape already serves returns without touching it.
    struct ProgramRingShape {
        quint32 width = 0;
        quint32 height = 0;
        quint32 format = 0;
        quint32 consumers = 0;
        bool valid = false;
    };
    ProgramRingShape m_programRingShape;
    // The consumer count the last "program ring" evidence line reported, so the idempotent enable
    // (and the stall recovery) does not log the same shape every retry.
    quint32 m_programRingLoggedConsumers = 0;

    // Window exposure (AUDIT-PREVIEW C5). Declared beside the owner registries it feeds: the poll
    // runs only while one of them has asked for a ring.
    QTimer m_exposureTimer;
    QPointer<QWindow> m_mainWindow;
    bool m_previewExposed = true;
    bool m_previewCloaked = false;
    bool m_mainWindowEverExposed = false;
    bool m_filterPreviewOccluded = false;
    qint64 m_occlusionLogMs = 0;
    // Worker body of previewSharedEnableFor/previewSharedReRequestFor, called with the mutex held.
    int enableProgramRingLocked(quint32 width, quint32 height, quint32 format, quint32 consumers);

    // ---- window exposure (docs/wip/perf/AUDIT-PREVIEW.md C5) --------------------
    // One monitor for the main window: Qt's expose/visibility transitions arrive through the event
    // filter, DWM's cloaked flag is folded in by a 2 Hz poll that only runs while an owner has
    // asked for a ring. Nothing here claims to detect a window merely covered by another window.
    bool eventFilter(QObject *watched, QEvent *event) override;
    void adoptMainWindow();
    void updateExposureState(const char *why, bool pollDwm);
    // The A/B preview target's owner bit is kept while the window is away (the request is deferred,
    // not cancelled); these two move the engine target only.
    void withdrawFilterPreviewForOcclusion();
    void restoreFilterPreviewForExposure();
    int enableFilterPreviewTargetLocked();
    int disableFilterPreviewTargetLocked();
    // Start/stop the exposure poll from the owner registries; called with m_engineMutex held.
    void updateExposurePollLocked();
    QString programRingOwnerNames();
    bool anyRingRequested();
    void logOcclusion(const char *action);

    // Declared before the engine handle: the store flushes before probe() can
    // destroy the engine that produced the pending documents.
    // One-shot first-run encoder choice (see autoSelectEncoderForFreshProfile).
    bool m_autoEncoderDone = false;
    ProfileStore *m_profileStore = nullptr;

    FerrousEngine *m_engine = nullptr;
    QTimer m_statsTimer;
    QTimer m_pollTimer;
    QTimer m_settingsRetry;
    QTimer m_collectionRetry;
    QTimer m_collectionSetRetry;
    QTimer m_collectionRefreshTimer;
    QTimer m_mutationTimer;
    QTimer m_obsWriteRefreshTimer;

    QString m_status;
    QString m_detail;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_engineVersion;
    QString m_engineShortVersion;
    QString m_renderer;
    QString m_lastError;
    QString m_statusJson;
    QString m_settingsPath;
    QString m_settingsApplyResult;
    QString m_collectionApplyResult;
    QString m_pendingSettingsDocument;
    QString m_pendingCollectionSetDocument;
    QString m_state;
    int m_sceneCount = 0;
    double m_engineFps = 0.0;
    bool m_ready = false;
    bool m_asyncStart = false;
    bool m_settingsPending = false;
    bool m_startupSettingsApply = true;
    bool m_startupCollectionPending = false;
    int m_settingsRetryCount = 0;
    int m_collectionRetryCount = 0;
    int m_collectionSetRetryCount = 0;
    int m_collectionRefreshAttempts = 0;
    int m_mutationAttempts = 0;

    QVariantList m_scenes;
    QVariantList m_sources;
    QVariantList m_sourceRows;
    qulonglong m_lastGroupId = 0;
    int m_activeScene = 0;
    QString m_activeSceneName;
    QString m_collectionJsonText;
    QString m_collectionStatus;
    QList<std::function<qint32()>> m_pendingMutations;

    // Source catalog and capture enumeration.
    QVariantList m_sourceKinds;
    QVariantList m_sourceKindGroups;
    QString m_sourceCatalogStatus;
    bool m_sourceCatalogInjected = false;
    QVariantList m_monitors;
    QVariantList m_windows;
    QVariantList m_cameras;
    QVariantList m_audioInputs;
    QVariantList m_audioOutputs;
    QVariantMap m_deviceListStates;
    QSet<QString> m_deviceListsPending;
    bool m_deviceListsInjected = false;
    QVariantList m_sourceStates;
    QSet<QString> m_unknownKindLogged;

    // OBS plugin sources: the last type-list snapshot and one request slot per item.
    QVariantMap m_obsHost;
    QVariantList m_obsTypes;
    struct ObsRequest {
        quint64 inFlight = 0; // serial the worker is answering (0 = none)
        quint64 want = 0;     // serial the UI is waiting for
        bool wantIsClick = false;
        QString wantName;
        int requests = 0;     // worker requests started
        int clicks = 0;       // clicks sent
        QStringList clickNames;
        int applied = 0;      // replies handed to the UI
        int superseded = 0;   // replies dropped because a newer request arrived
        QString lastPatch;
        QString lastTree;
    };
    QHash<qulonglong, ObsRequest> m_obsRequests;
    quint64 m_obsSerial = 0;
    // Settings written but not yet visible to a fresh tree: one short single-shot re-read.
    QSet<qulonglong> m_obsWriteRefresh;
    bool m_obsInjected = false;
    // Per-source error text from FERROUS_EV_SOURCE_ERROR. `ferrous_source_info` is silent for a
    // source that never opened, so without this the row had no reason to show why it was dead.
    mutable QHash<qulonglong, QString> m_sourceErrorText;
    QString m_lastSourceErrorText;
    QHash<qulonglong, QString> m_obsTreeFixture;
    QHash<qulonglong, QString> m_obsClickFixture;
    int m_obsVerifyDelayMs = 0;

    QStringList m_eventLog;
    QString m_lastEvent;
    QString m_lastEventKind;
    bool m_lastEventError = false;
    int m_eventCount = 0;
    int m_droppedEvents = 0;

    // Folded from the stats `gpu` object (see ingestStatsJson).
    bool m_gpuAvailable = false;
    quint64 m_gpuEpoch = 0;
    int m_gpuResets = 0;
    bool m_gpuRecovering = false;
    bool m_gpuCpuFallback = false;
    QString m_gpuReason;
    qint64 m_gpuIngestAtMs = -1;
    bool m_gpuVerifyHold = false;

    QElapsedTimer m_windowShownClock;
    QElapsedTimer m_appClock;
    bool m_windowShown = false;
    qint64 m_windowShownAtMs = -1;
    qint64 m_firstFrameMs = -1;
    qint64 m_asyncStartMs = -1;
    qint64 m_asyncStartAtMs = -1;
};
