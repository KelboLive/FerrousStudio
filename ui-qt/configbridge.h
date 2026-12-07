#pragma once

#include <QHash>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QPointer>
#include <QString>
#include <QStringList>
#include <QThreadPool>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>

#include <ferrous_config.h>

class EngineBridge;

// Qt binding for the configuration service (`ferrous_config_ffi.dll`).
//
// The service is the source of truth for the Settings window: it returns the
// `ferrous.config.schema/1` document (8 tabs, groups, 64 fields with labels,
// ranges, defaults, options, visibility and secret flags), validates a whole
// settings document, and stores named presets. The bridge never hard-codes a
// label, range or default; QML renders whatever the schema says.
//
// Flow (binding):
//
//   * The base document is `EngineBridge::settingsJson()` (which calls
//     `ferrous_engine_settings_json`). Edits mutate a *copy*. Apply sends that
//     whole document through `ferrous_engine_apply_settings_async`; it never
//     sends a bare patch.
//   * Every edit runs `ferrous_config_validate_json` on the full document, so
//     the dialog can mark the offending row immediately. `apply()` is refused
//     while any error exists or the engine is not running. Fields whose schema
//     `affects` is `restart` only produce a warning in the footer.
//   * Preset calls rewrite one bounded file, so they run on a one-thread pool
//     and report back through `presetResult()`. A loaded preset only replaces
//     the in-memory document and marks it dirty; it is never applied by itself.
//     Secrets cleared by the service while storing a preset are restored from
//     the current document (the stream key / destination keys / PINs / remote
//     password stay as they are).
//   * `ferrous_config_last_error()` is not cleared by a successful call, so it
//     is read only immediately after a failure.
//
// No setting value is ever logged, shown in `report()` or echoed by a preset
// status. Secret fields are marked by the schema and rendered masked by QML;
// `secretReport()` proves only presence, never content.
class ConfigBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY stateChanged)
    Q_PROPERTY(QString schemaId READ schemaId NOTIFY stateChanged)

    // ---- schema -----------------------------------------------------------
    Q_PROPERTY(QVariantMap schema READ schema NOTIFY schemaChanged)
    Q_PROPERTY(QVariantList tabs READ tabs NOTIFY schemaChanged)
    // Every top-level field, with tabId/tabLabel/groupId/groupLabel added.
    Q_PROPERTY(QVariantList allFields READ allFields NOTIFY schemaChanged)
    Q_PROPERTY(int tabCount READ tabCount NOTIFY schemaChanged)
    Q_PROPERTY(int fieldCount READ fieldCount NOTIFY schemaChanged)
    Q_PROPERTY(QString searchQuery READ searchQuery WRITE setSearchQuery NOTIFY searchChanged)
    Q_PROPERTY(QVariantList filteredFields READ filteredFields NOTIFY searchChanged)

    // ---- live document ----------------------------------------------------
    // Compact JSON of the edited document. Never log this: it holds secrets.
    Q_PROPERTY(QString document READ document NOTIFY documentChanged)
    Q_PROPERTY(bool documentLoaded READ documentLoaded NOTIFY documentChanged)
    // True when the document came from a running engine (not schema defaults).
    Q_PROPERTY(bool documentLive READ documentLive NOTIFY documentChanged)
    Q_PROPERTY(bool dirty READ dirty NOTIFY editStateChanged)
    // The mockup's staged-changes rail: one entry per schema field whose value
    // differs from the engine's baseline document.
    Q_PROPERTY(QVariantList changes READ changes NOTIFY changesChanged)
    Q_PROPERTY(int revision READ revision NOTIFY revisionChanged)
    Q_PROPERTY(QString sourceText READ sourceText NOTIFY documentChanged)

    // ---- validation / apply ----------------------------------------------
    Q_PROPERTY(QVariantList errors READ errors NOTIFY validationChanged)
    Q_PROPERTY(QVariantList warnings READ warnings NOTIFY validationChanged)
    Q_PROPERTY(bool valid READ valid NOTIFY validationChanged)
    Q_PROPERTY(int errorCount READ errorCount NOTIFY validationChanged)
    Q_PROPERTY(int warningCount READ warningCount NOTIFY validationChanged)
    Q_PROPERTY(QString restartNotice READ restartNotice NOTIFY editStateChanged)
    Q_PROPERTY(bool busy READ busy NOTIFY applyChanged)
    Q_PROPERTY(QString applyState READ applyState NOTIFY applyChanged)
    Q_PROPERTY(QString applyText READ applyText NOTIFY applyChanged)
    Q_PROPERTY(bool canApply READ canApply NOTIFY applyChanged)

    // ---- presets ----------------------------------------------------------
    Q_PROPERTY(QVariantList presets READ presets NOTIFY presetsChanged)
    Q_PROPERTY(QString presetStatus READ presetStatus NOTIFY presetsChanged)
    Q_PROPERTY(QString presetPath READ presetPath NOTIFY presetsChanged)
    Q_PROPERTY(bool presetBusy READ presetBusy NOTIFY presetsChanged)
    Q_PROPERTY(int presetCount READ presetCount NOTIFY presetsChanged)

public:
    // Result of one preset worker call. Public so the QRunnable in the .cpp can
    // name it; not part of the QML surface.
    struct PresetResult {
        QString operation;
        QString name;
        bool ok = false;
        QString raw;
        QString error;
        QString detail;
    };

    explicit ConfigBridge(EngineBridge *engine, QObject *parent = nullptr);
    ~ConfigBridge() override;

    bool available() const;
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString libraryPath() const { return m_libraryPath; }
    QString detail() const { return m_detail; }
    QString lastError() const { return m_lastError; }
    QString schemaId() const { return m_schemaId; }

    QVariantMap schema() const { return m_schema; }
    QVariantList tabs() const { return m_tabs; }
    QVariantList allFields() const { return m_allFields; }
    int tabCount() const { return m_tabs.size(); }
    int fieldCount() const { return m_allFields.size(); }
    QString searchQuery() const { return m_searchQuery; }
    void setSearchQuery(const QString &query);
    QVariantList filteredFields() const { return m_filtered; }

    QString document() const;
    bool documentLoaded() const { return !m_document.isEmpty(); }
    bool documentLive() const { return m_documentLive; }
    bool dirty() const;
    QVariantList changes() const;
    int revision() const { return m_revision; }
    QString sourceText() const;

    QVariantList errors() const { return m_errors; }
    QVariantList warnings() const { return m_warnings; }
    bool valid() const { return m_errors.isEmpty(); }
    int errorCount() const { return m_errors.size(); }
    int warningCount() const { return m_warnings.size(); }
    QString restartNotice() const { return m_restartNotice; }

    bool busy() const { return m_busy; }
    QString applyState() const { return m_applyState; }
    QString applyText() const { return m_applyText; }
    bool canApply() const;

    QVariantList presets() const { return m_presets; }
    QString presetStatus() const { return m_presetStatus; }
    QString presetPath() const { return m_presetPath; }
    bool presetBusy() const { return m_pendingPresetOps > 0; }
    int presetCount() const { return m_presets.size(); }

    // Fields of one tab in group order (each map carries tab/group ids).
    Q_INVOKABLE QVariantList fields(const QString &tabId) const;
    // The top-level schema field whose path is `path` or a prefix of it
    // (destinations[0].key -> destinations). Empty when unknown.
    Q_INVOKABLE QVariantMap fieldForPath(const QString &path) const;

    // Dotted-path read/write. Values are coerced by the schema `kind` but never
    // clamped or enum-checked: validate() is what reports bad values.
    Q_INVOKABLE QVariant value(const QString &path) const;
    Q_INVOKABLE bool setValue(const QString &path, const QVariant &value);

    Q_INVOKABLE void revert();
    // Reverts one staged field to its engine baseline value.
    Q_INVOKABLE void revertPath(const QString &path);
    Q_INVOKABLE bool resetDefaults();
    // Re-reads the engine's document. Keeps local edits when `dirty` unless
    // `force` is true. Returns true when a live document was loaded.
    Q_INVOKABLE bool refreshDocument(bool force = false);

    // Runs the validator on the whole document and returns the report.
    Q_INVOKABLE QVariantMap validate();
    // Empty when the field has no error / warning.
    Q_INVOKABLE QString errorAt(const QString &path) const;
    Q_INVOKABLE QString warningAt(const QString &path) const;

    // Refused while invalid, busy, without a live document or while the engine
    // is not running. On success the whole document is queued through the
    // engine's async apply; completion arrives as settings_applied / _failed.
    Q_INVOKABLE bool apply();

    // ---- presets ----------------------------------------------------------
    Q_INVOKABLE bool refreshPresets();
    Q_INVOKABLE bool savePreset(const QString &name);
    Q_INVOKABLE bool loadPreset(const QString &name);
    Q_INVOKABLE bool deletePreset(const QString &name);
    Q_INVOKABLE bool importPreset(const QString &path);
    Q_INVOKABLE bool exportPreset(const QString &path, const QString &name);

    // ---- diagnostics (never contain a setting value) ----------------------
    Q_INVOKABLE QString report() const;
    Q_INVOKABLE QString secretReport() const;
    Q_INVOKABLE bool isSecret(const QString &path) const;
    // "set" or "empty": never the value itself.
    Q_INVOKABLE QString secretState(const QString &path) const;

    // ---- offline evidence helpers (only act with setVerifyMode(true)) -----
    void setVerifyMode(bool verify) { m_verifyMode = verify; }
    Q_INVOKABLE bool verifySetEngineReady(bool ready);
    // Applies a schema-valid value change to a known field without a spinner.
    Q_INVOKABLE bool verifySetValue(const QString &path, const QVariant &value);

    // Worker completion, delivered on the GUI thread by the preset runnable.
    // Not for QML use.
    void finishPreset(const PresetResult &result);

signals:
    void stateChanged();
    void schemaChanged();
    void searchChanged();
    void documentChanged();
    void fieldChanged(const QString &path);
    void editStateChanged();
    void changesChanged();
    void revisionChanged();
    void validationChanged();
    void applyChanged();
    void presetsChanged();
    // operation: list/save/load/delete/import/export. `detail` never holds a
    // setting value.
    void presetResult(const QString &operation, bool ok, const QString &detail);

private:
    using AbiVersionFn = quint32 (*)();
    using VersionStringFn = const char *(*)();
    using LastErrorFn = const char *(*)();
    using StringFreeFn = void (*)(char *);
    using SchemaJsonFn = FerrousConfigCode (*)(char **);
    using ValidateJsonFn = FerrousConfigCode (*)(const char *, char **);
    using PresetsJsonFn = FerrousConfigCode (*)(char **);
    using PresetSaveFn = FerrousConfigCode (*)(const char *, const char *);
    using PresetLoadFn = FerrousConfigCode (*)(const char *, char **);
    using PresetDeleteFn = FerrousConfigCode (*)(const char *);
    using PresetImportFn = FerrousConfigCode (*)(const char *, char **);
    using PresetExportFn = FerrousConfigCode (*)(const char *, const char *);

    void loadLibrary();
    void loadSchema();
    void buildIndex();
    void rebuildFiltered();
    void updateDocumentSource();
    bool engineReady() const;
    void revalidate();
    void updateDirtyState();
    void updateRestartNotice();
    void setLastError(const QString &error);
    void setApplyState(const QString &state, const QString &text);
    void onEngineEvent(const QString &kind, const QString &message, bool error);
    void onEngineStatusChanged();

    QJsonObject defaultsDocument() const;
    QJsonValue coerceValue(const QJsonObject &field, const QVariant &value) const;
    static QJsonValue valueAt(const QJsonObject &root, const QString &path);
    static bool setAt(QJsonObject &root, const QString &path, const QJsonValue &value);
    static QString codeName(qint32 code);
    QString takeLastError() const;
    static void mergeSecrets(QJsonObject &target, const QJsonObject &current);
    static bool isSecretLeaf(const QString &key);

    QString displayValue(const QVariantMap &field, const QJsonValue &value) const;
    QVariantMap makeFieldMap(const QJsonObject &field, const QString &tabId,
                             const QString &tabLabel, const QString &groupId,
                             const QString &groupLabel) const;

    void enqueuePreset(const QString &operation, const QString &name,
                       const QString &path, const QString &settingsJson);
    void applyPresetList(const QByteArray &raw);
    void applyPresetLoad(const QString &name, const QByteArray &raw);

    EngineBridge *m_engine = nullptr;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    QString m_schemaId;
    bool m_abiOk = false;

    AbiVersionFn m_abiVersionFn = nullptr;
    VersionStringFn m_versionStringFn = nullptr;
    LastErrorFn m_lastErrorFn = nullptr;
    StringFreeFn m_stringFreeFn = nullptr;
    SchemaJsonFn m_schemaJsonFn = nullptr;
    ValidateJsonFn m_validateJsonFn = nullptr;
    PresetsJsonFn m_presetsJsonFn = nullptr;
    PresetSaveFn m_presetSaveFn = nullptr;
    PresetLoadFn m_presetLoadFn = nullptr;
    PresetDeleteFn m_presetDeleteFn = nullptr;
    PresetImportFn m_presetImportFn = nullptr;
    PresetExportFn m_presetExportFn = nullptr;

    QVariantMap m_schema;
    QVariantList m_tabs;
    QVariantList m_allFields;
    QHash<QString, QJsonObject> m_fieldByPath;

    QString m_searchQuery;
    QVariantList m_filtered;

    QJsonObject m_document;
    QJsonObject m_baseDocument;
    bool m_documentLive = false;
    bool m_dirty = false;
    int m_revision = 0;
    QString m_documentSource;

    QVariantList m_errors;
    QVariantList m_warnings;
    QString m_restartNotice;
    bool m_busy = false;
    QString m_applyState = QStringLiteral("idle");
    QString m_applyText;
    QString m_lastError;

    QVariantList m_presets;
    QString m_presetStatus;
    QString m_presetPath;
    QThreadPool m_presetPool;
    QTimer m_applyTimeout;
    int m_pendingPresetOps = 0;
    bool m_shuttingDown = false;

    bool m_verifyMode = false;
    bool m_verifyEngineReadyValid = false;
    bool m_verifyEngineReady = false;
};
