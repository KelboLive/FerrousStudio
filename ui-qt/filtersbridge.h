#pragma once

#include <QHash>
#include <QJsonArray>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QSet>
#include <QString>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include <ferrous.h>
#include <ferrous_filters.h>

class EngineBridge;

// Qt binding for the filter data layer (`ferrous_filters_ffi.dll`).
//
// The schema is the source of truth: the Add-filter menu, the parameter
// editors, their ranges/units and the implemented/planned split all come from
// `ferrous.filters.schema/1`. Nothing here mirrors `ferrous-core`'s filter
// fields by hand.
//
// A chain is edited **locally** and only written to the engine on Apply():
//
//   1. `setSourceId()` reads the source from EngineBridge.collectionJson()
//      (`video_filters` / `audio_filters` on the scene item) and keeps a copy of
//      both chains per media, plus the last chain read from the engine.
//   2. add / remove / move / setEnabled / setParam call the crate's chain
//      operations on the local chain. Each operation validates the whole result
//      and returns a new chain; a failing edit keeps the old one and shows
//      `lastError`.
//   3. `validate` (the crate, not a copy of its rules) decides `valid`, the
//      inline errors and the warning list. Apply is disabled while invalid.
//   4. `apply()` validates both chains once more, then sends **one**
//      `ferrous_source_update_json` item with `video_filters` and
//      `audio_filters`, and confirms the result by re-reading the collection.
//      A call that the FFI accepts but ignores is reported as not saved (see
//      the crate README: `ItemPatch` has no filter fields yet); the local chain
//      and `dirty` are kept so the user can retry.
//
// Presets use the crate's store (`filter-presets.json`, `FERROUS_CONFIG_DIR` is
// honoured, so evidence runs stay inside their verify directory). Every
// returned `char *` is released with `ferrous_filters_string_free`;
// `ferrous_filters_last_error()` is static and is never freed.
class FiltersBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)

    // ---- schema -----------------------------------------------------------
    // The schema is exposed both parsed (`schema`) and as its marker
    // (`schemaId`) so the panel can show which contract it was built from.
    Q_PROPERTY(QVariantMap schema READ schema NOTIFY schemaChanged)
    Q_PROPERTY(QString schemaId READ schemaId NOTIFY schemaChanged)
    Q_PROPERTY(int maxChain READ maxChain NOTIFY schemaChanged)

    // ---- add menu (current media, implemented kinds only) -----------------
    Q_PROPERTY(QString media READ media WRITE setMedia NOTIFY mediaChanged)
    Q_PROPERTY(QVariantList kinds READ kinds NOTIFY mediaChanged)
    Q_PROPERTY(QVariantList kindGroups READ kindGroups NOTIFY mediaChanged)
    // The full per-media lists, filtered to `implemented: true` (the id is
    // `media + "/" + kind`, so `plugin` appears once per media).
    Q_PROPERTY(QVariantList videoKinds READ videoKinds NOTIFY mediaChanged)
    Q_PROPERTY(QVariantList audioKinds READ audioKinds NOTIFY mediaChanged)
    // Planned kinds are never offered; they are exposed for the tooltip/log.
    Q_PROPERTY(QVariantList planned READ planned NOTIFY mediaChanged)

    // ---- chain ------------------------------------------------------------
    Q_PROPERTY(QVariantList rows READ rows NOTIFY chainChanged)
    Q_PROPERTY(int filterCount READ filterCount NOTIFY chainChanged)
    Q_PROPERTY(QVariantList errors READ errors NOTIFY chainChanged)
    Q_PROPERTY(QVariantList warnings READ warnings NOTIFY chainChanged)
    Q_PROPERTY(bool valid READ valid NOTIFY chainChanged)
    Q_PROPERTY(bool dirty READ dirty NOTIFY chainChanged)
    Q_PROPERTY(bool canApply READ canApply NOTIFY chainChanged)
    Q_PROPERTY(QString chainJson READ chainJson NOTIFY chainChanged)
    Q_PROPERTY(QString status READ status NOTIFY chainChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY chainChanged)

    // ---- selected source ---------------------------------------------------
    Q_PROPERTY(bool hasSource READ hasSource NOTIFY sourceChanged)
    Q_PROPERTY(qulonglong sourceId READ sourceId NOTIFY sourceChanged)
    Q_PROPERTY(QString sourceName READ sourceName NOTIFY sourceChanged)

    // ---- presets -----------------------------------------------------------
    Q_PROPERTY(QVariantList presets READ presets NOTIFY presetsChanged)
    Q_PROPERTY(int presetCount READ presetCount NOTIFY presetsChanged)

    // ---- FILTERS-AB: the before/after comparison (docs/wip/ui-parity/FILTERS-AB.md) -----------
    //
    // The pane's comparison of one item is composed by the *engine* on its `preview` shared
    // target; this bridge owns the request document and the status document (steps 4/5 of the
    // design). It does not own the picture: the ring item is the pane's lane, so what lives here
    // is exactly what the ABI returns — `itemId`/`side`/`serial` of the picture that was composed,
    // the stale reason, and the ring facts the status carries.
    //
    // The edit `serial` advances here, not in QML: every *accepted* staged edit bumps it (see
    // `applyLocal()`, the single funnel every chain edit passes through, and `apply()`/`revert()`/
    // `loadPreset()` for the other accepted changes). A refused edit returns before the chain is
    // replaced, so it cannot bump the serial and cannot leave a stale picture claiming to be new.
    //
    // Polling is one QTimer at 4 Hz that runs *only* while a request is live and the dock is
    // visible (`setPreviewPaneVisible`); with the pane closed there is no timer at all.
    Q_PROPERTY(bool filterPreviewRequested READ filterPreviewRequested NOTIFY filterPreviewChanged)
    Q_PROPERTY(bool filterPreviewActive READ filterPreviewActive NOTIFY filterPreviewChanged)
    Q_PROPERTY(bool filterPreviewStale READ filterPreviewStale NOTIFY filterPreviewChanged)
    Q_PROPERTY(QString filterPreviewReason READ filterPreviewReason NOTIFY filterPreviewChanged)
    // The requested side: 1 = the staged (filtered) picture, 0 = the original.
    Q_PROPERTY(int filterPreviewSide READ filterPreviewSide NOTIFY filterPreviewChanged)
    // The edit serial the *picture* was drawn for (the engine's status), and the one the bridge
    // last sent. They differ while a coalesced edit is in flight (FILTERS-AB §10.4).
    Q_PROPERTY(qulonglong filterPreviewSerial READ filterPreviewSerial NOTIFY filterPreviewChanged)
    Q_PROPERTY(qulonglong filterPreviewEditSerial READ filterPreviewEditSerial
                   NOTIFY filterPreviewChanged)
    Q_PROPERTY(qulonglong filterPreviewItemId READ filterPreviewItemId NOTIFY filterPreviewChanged)
    // The two labels the pane draws: one caption naming the side shown, and the status line
    // (live / not composed yet / the engine's own reason).
    Q_PROPERTY(QString filterPreviewCaption READ filterPreviewCaption NOTIFY filterPreviewChanged)
    Q_PROPERTY(QString filterPreviewStateText READ filterPreviewStateText
                   NOTIFY filterPreviewChanged)
    // Whether the pane told us it is on screen; the poll timer is gated on this and a request.
    Q_PROPERTY(bool filterPreviewPaneVisible READ filterPreviewPaneVisible
                   NOTIFY filterPreviewChanged)
    // The status document's `target` object: the ring a pane opens its texture from.
    Q_PROPERTY(bool filterPreviewRingEnabled READ filterPreviewRingEnabled
                   NOTIFY filterPreviewChanged)
    Q_PROPERTY(bool filterPreviewRingSupported READ filterPreviewRingSupported
                   NOTIFY filterPreviewChanged)
    Q_PROPERTY(QString filterPreviewRingReason READ filterPreviewRingReason
                   NOTIFY filterPreviewChanged)
    Q_PROPERTY(qulonglong filterPreviewRingGeneration READ filterPreviewRingGeneration
                   NOTIFY filterPreviewChanged)
    Q_PROPERTY(qulonglong filterPreviewRingSerial READ filterPreviewRingSerial
                   NOTIFY filterPreviewChanged)
    Q_PROPERTY(int filterPreviewRingConsumers READ filterPreviewRingConsumers
                   NOTIFY filterPreviewChanged)
    Q_PROPERTY(int filterPreviewRingWidth READ filterPreviewRingWidth NOTIFY filterPreviewChanged)
    Q_PROPERTY(int filterPreviewRingHeight READ filterPreviewRingHeight NOTIFY filterPreviewChanged)
    // FerrousCode of the last set/clear: 0 = ok, negative = the engine refused (the reason is in
    // the status document once it polls, or `EngineBridge::codeName` names the code).
    Q_PROPERTY(int filterPreviewLastCode READ filterPreviewLastCode NOTIFY filterPreviewChanged)

public:
    explicit FiltersBridge(EngineBridge *engine, QObject *parent = nullptr);
    ~FiltersBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }

    QVariantMap schema() const { return m_schema; }
    QString schemaId() const { return m_schemaId; }
    int maxChain() const { return m_maxChain; }

    QString media() const { return m_media; }
    Q_INVOKABLE void setMedia(const QString &media);
    QVariantList kinds() const { return m_media == QStringLiteral("audio") ? m_audioKinds : m_videoKinds; }
    QVariantList kindGroups() const { return m_media == QStringLiteral("audio") ? m_audioGroups : m_videoGroups; }
    QVariantList videoKinds() const { return m_videoKinds; }
    QVariantList audioKinds() const { return m_audioKinds; }
    QVariantList planned() const { return m_media == QStringLiteral("audio") ? m_audioPlanned : m_videoPlanned; }
    int videoKindCount() const { return m_videoKinds.size(); }
    int audioKindCount() const { return m_audioKinds.size(); }

    QVariantList rows() const { return m_rows; }
    int filterCount() const { return m_rows.size(); }
    QVariantList errors() const { return m_errors; }
    QVariantList warnings() const { return m_warnings; }
    bool valid() const { return m_valid; }
    bool dirty() const;
    bool canApply() const;
    QString chainJson() const;
    QString status() const { return m_status; }
    QString lastError() const { return m_lastError; }

    bool hasSource() const { return m_sourceId != 0; }
    qulonglong sourceId() const { return m_sourceId; }
    QString sourceName() const { return m_sourceName; }

    QVariantList presets() const { return m_presets; }
    int presetCount() const { return m_presets.size(); }

    // ---- FILTERS-AB: the comparison request/status -------------------------
    bool filterPreviewRequested() const { return m_previewRequested; }
    bool filterPreviewActive() const { return m_previewActive; }
    bool filterPreviewStale() const { return m_previewStale; }
    QString filterPreviewReason() const { return m_previewReason; }
    int filterPreviewSide() const { return m_previewSide; }
    qulonglong filterPreviewSerial() const { return m_previewSerial; }
    qulonglong filterPreviewEditSerial() const { return m_previewEditSerial; }
    qulonglong filterPreviewItemId() const { return m_previewItemId; }
    QString filterPreviewCaption() const;
    QString filterPreviewStateText() const;
    bool filterPreviewPaneVisible() const { return m_previewPaneVisible; }
    bool filterPreviewRingEnabled() const { return m_ringEnabled; }
    bool filterPreviewRingSupported() const { return m_ringSupported; }
    QString filterPreviewRingReason() const { return m_ringReason; }
    qulonglong filterPreviewRingGeneration() const { return m_ringGeneration; }
    qulonglong filterPreviewRingSerial() const { return m_ringSerial; }
    int filterPreviewRingConsumers() const { return m_ringConsumers; }
    int filterPreviewRingWidth() const { return m_ringWidth; }
    int filterPreviewRingHeight() const { return m_ringHeight; }
    int filterPreviewLastCode() const { return m_previewLastCode; }

    // Selects the source whose chains are edited. 0 clears the panel.
    Q_INVOKABLE void setSourceId(qulonglong id);
    // Re-reads the source from the collection. A dirty chain is kept.
    Q_INVOKABLE void refresh();

    // Local chain edits. Each returns false and sets lastError when the crate
    // refuses the edit; in that case the local chain is unchanged.
    Q_INVOKABLE bool add(const QString &kindId);
    Q_INVOKABLE bool remove(int index);
    Q_INVOKABLE bool move(int from, int to);
    Q_INVOKABLE bool setEnabled(int index, bool enabled);
    Q_INVOKABLE bool setParam(int index, const QString &paramId, const QVariant &value);
    Q_INVOKABLE bool revert();
    Q_INVOKABLE bool apply();

    // Advanced settings are behind a per-row "More" toggle. The flag lives here
    // so a chain refresh (which rebuilds the delegates) keeps it.
    Q_INVOKABLE void setAdvanced(int index, bool open);
    Q_INVOKABLE bool isAdvanced(int index) const { return m_advanced.contains(index); }
    Q_INVOKABLE void setAllAdvanced(bool open = false);

    // Presets. `name` is the label shown in the combo; import/export use a path.
    Q_INVOKABLE bool refreshPresets();
    Q_INVOKABLE bool savePreset(const QString &name);
    Q_INVOKABLE bool loadPreset(const QString &name);
    Q_INVOKABLE bool deletePreset(const QString &name);
    Q_INVOKABLE bool importPreset(const QString &path);
    Q_INVOKABLE bool exportPreset(const QString &path, const QString &name);

    // Verify/diagnostics summary (one compact JSON object).
    Q_INVOKABLE QString report() const;

    // FILTERS-AB: asks the engine's `preview` target to compare `itemId` alone, using this
    // bridge's staged video chain. `side` is 1 for the staged (filtered) picture or 0 for the
    // original; `serial` is the caller's edit counter (pass `filterPreviewEditSerial`). The
    // bridge keeps the larger of the two so the serial can never go backwards. `itemId` must be
    // the loaded source: the staged chain is that item's.
    //
    // Returns the FerrousCode (`FERROUS_OK` = accepted; a negative code is also stored in
    // `filterPreviewLastCode`, with the engine's own message in `lastError`-style text via
    // `filterPreviewReason` once a status poll answers). Withdraws nothing on failure: a refused
    // *request* leaves the previous one live, exactly as the engine does.
    Q_INVOKABLE int setFilterPreview(qulonglong itemId, int side, qulonglong serial = 0);
    // Withdraws the request (the pane's toggle off, dock close or item change). Safe when nothing
    // is requested. Stops the poll timer.
    Q_INVOKABLE int clearFilterPreview();
    // Demand gate: the pane reports its own visibility. Hiding the pane withdraws the request and
    // stops the timer (FILTERS-AB §4.5: the last picture is dropped, not frozen).
    Q_INVOKABLE void setPreviewPaneVisible(bool visible);
    // One status read (the 4 Hz timer calls this; the verify case may call it directly).
    Q_INVOKABLE void pollFilterPreview();

signals:
    void stateChanged();
    void schemaChanged();
    void mediaChanged();
    void sourceChanged();
    void chainChanged();
    void presetsChanged();
    // Every FILTERS-AB property above changes through this one signal (a status poll updates
    // several at once, and the pane redraws one label from them).
    void filterPreviewChanged();

private:
    using AbiVersionFn = quint32 (*)();
    using VersionStringFn = const char *(*)();
    using LastErrorFn = const char *(*)();
    using StringFreeFn = void (*)(char *);
    using OutJsonFn = FerrousFiltersCode (*)(char **);
    using ValidateFn = FerrousFiltersCode (*)(const char *, const char *, char **);
    using AddFn = FerrousFiltersCode (*)(const char *, const char *, const char *, char **);
    using RemoveFn = FerrousFiltersCode (*)(const char *, const char *, quint32, char **);
    using MoveFn = FerrousFiltersCode (*)(const char *, const char *, quint32, quint32, char **);
    using EnabledFn = FerrousFiltersCode (*)(const char *, const char *, quint32, bool, char **);
    using PatchFn = FerrousFiltersCode (*)(const char *, const char *, quint32, const char *,
                                           char **);
    using PresetSaveFn = FerrousFiltersCode (*)(const char *, const char *, const char *);
    using PresetLoadFn = FerrousFiltersCode (*)(const char *, char **);
    using PresetDeleteFn = FerrousFiltersCode (*)(const char *);
    using PresetImportFn = FerrousFiltersCode (*)(const char *, char **);
    using PresetExportFn = FerrousFiltersCode (*)(const char *, const char *);

    void loadLibrary();
    void loadSchema();
    void buildKinds();
    void rebuildRows();
    void rebuildPresets();
    QString takeLastError() const;
    QString chainText(const QJsonArray &chain) const;
    QJsonArray chainFromText(const QByteArray &text) const;
    QJsonArray &currentChain();
    const QJsonArray &currentChain() const;
    QJsonArray &chainFor(const QString &media);
    QJsonObject kindEntry(const QString &media, const QString &id) const;
    QJsonObject sourceItem() const;
    void readSource();
    void updateEngineChains(const QJsonObject &item);
    void onCollectionChanged();
    void adoptEngineChains();
    bool applyLocal(const QString &what, qint32 code, char *out);
    bool validateInto(const QString &media, const QJsonArray &chain, QVariantList *errors,
                      QVariantList *warnings, bool *ok) const;
    QVariantList buildRows(const QString &media, const QJsonArray &chain,
                           const QVariantList &issues) const;
    QVariantList buildErrors(const QString &media, const QJsonArray &chain,
                             const QJsonArray &issues) const;
    QVariantMap paramData(const QJsonObject &param, const QJsonObject &entry,
                          const QHash<QString, QString> &paramErrors) const;
    void setStatus(const QString &status, const QString &error = QString());

    // FILTERS-AB internals.
    // Resolves the two preview exports (plus the engine's string free / last error) from the DLL
    // EngineBridge already loaded, the same way MixerBridge resolves its extras. Retried until the
    // engine is up; `filterPreviewAvailable()` stays false in between.
    void resolvePreviewFfi();
    bool previewFfiReady() const;
    // Starts/stops the 4 Hz timer from (request, pane visible).
    void updatePreviewTimer();
    // Reads one status document; returns false (and leaves the last document alone) when the
    // engine or the export is not there. Sets `error` when the call itself failed.
    bool readPreviewStatus(QString *error = nullptr);
    // Applies one status document to the properties; emits only when something changed.
    void applyPreviewStatus(const QJsonObject &status);
    // The engine's own message for the last refused preview call (empty when none).
    QString previewEngineError() const;
    // Bumps the edit serial for an accepted staged change and re-requests the picture when the
    // comparison is live, so the pane follows the edit without the user touching anything.
    void stagedChainChanged();

    EngineBridge *m_engine = nullptr;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    bool m_abiOk = false;

    AbiVersionFn m_abiVersion = nullptr;
    VersionStringFn m_versionStringFn = nullptr;
    LastErrorFn m_lastErrorFn = nullptr;
    StringFreeFn m_stringFree = nullptr;
    OutJsonFn m_schemaFn = nullptr;
    ValidateFn m_validate = nullptr;
    ValidateFn m_checkPaths = nullptr;
    ValidateFn m_describe = nullptr;
    AddFn m_add = nullptr;
    RemoveFn m_remove = nullptr;
    MoveFn m_move = nullptr;
    EnabledFn m_setEnabled = nullptr;
    PatchFn m_patch = nullptr;
    OutJsonFn m_presetsJson = nullptr;
    PresetSaveFn m_presetSave = nullptr;
    PresetLoadFn m_presetLoad = nullptr;
    PresetDeleteFn m_presetDelete = nullptr;
    PresetImportFn m_presetImport = nullptr;
    PresetExportFn m_presetExport = nullptr;

    QVariantMap m_schema;
    QString m_schemaId;
    int m_maxChain = 64;
    QHash<QString, QJsonObject> m_kindTable; // key: "video/chroma_key"
    QVariantList m_videoKinds;
    QVariantList m_audioKinds;
    QVariantList m_videoGroups;
    QVariantList m_audioGroups;
    QVariantList m_videoPlanned;
    QVariantList m_audioPlanned;

    QString m_media = QStringLiteral("video");
    QJsonArray m_videoChain;
    QJsonArray m_audioChain;
    QJsonArray m_engineVideo;
    QJsonArray m_engineAudio;
    qulonglong m_sourceId = 0;
    QString m_sourceName;

    QVariantList m_rows;
    QVariantList m_errors;
    QVariantList m_warnings;
    bool m_valid = true;
    QSet<int> m_advanced;

    QVariantList m_presets;
    QVariantList m_allPresets;

    QString m_status;
    QString m_lastError;

    // ---- FILTERS-AB: the engine preview exports this bridge resolves itself -------------
    // EngineBridge does not wrap the A/B exports (they arrived after its table was frozen), so the
    // bridge opens the same DLL a second time — PreventUnloadHint only bumps its refcount — and
    // calls them with `EngineBridge::audioHandle()`, exactly as MixerBridge does for its extras.
    using PreviewSetFn = qint32 (*)(FerrousEngine *, const char *);
    using PreviewStatusFn = qint32 (*)(FerrousEngine *, char **);
    using PreviewStringFreeFn = void (*)(char *);
    using PreviewLastErrorFn = qint32 (*)(FerrousEngine *, char **);

    QLibrary *m_previewLibrary = nullptr;
    PreviewSetFn m_previewSet = nullptr;
    PreviewStatusFn m_previewStatusFn = nullptr;
    PreviewStringFreeFn m_previewStringFree = nullptr;
    PreviewLastErrorFn m_previewLastError = nullptr;
    bool m_previewResolved = false;

    // 4 Hz while (requested && pane visible); otherwise not running.
    QTimer m_previewTimer;
    bool m_previewPaneVisible = false;
    bool m_previewRequested = false;
    bool m_previewActive = false;
    bool m_previewStale = false;
    QString m_previewReason;
    int m_previewSide = 1;              // 1 = staged/filtered (B), 0 = original (A)
    qulonglong m_previewSerial = 0;     // the serial the picture was drawn for
    qulonglong m_previewEditSerial = 0; // the bridge's accepted-edit counter
    qulonglong m_previewItemId = 0;     // the item the live request names
    qulonglong m_previewShownItemId = 0; // the item the last composed picture belongs to
    int m_previewLastCode = 0;
    // The status document's `target` object (the ring the pane opens its texture from).
    bool m_ringEnabled = false;
    bool m_ringSupported = false;
    QString m_ringReason;
    qulonglong m_ringGeneration = 0;
    qulonglong m_ringSerial = 0;
    int m_ringConsumers = 0;
    int m_ringWidth = 0;
    int m_ringHeight = 0;
};
