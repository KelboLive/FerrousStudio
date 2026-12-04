#pragma once

#include <QHash>
#include <QJsonArray>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QSet>
#include <QString>
#include <QVariantList>
#include <QVariantMap>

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

signals:
    void stateChanged();
    void schemaChanged();
    void mediaChanged();
    void sourceChanged();
    void chainChanged();
    void presetsChanged();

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
};
