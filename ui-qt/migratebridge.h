#pragma once

#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QThreadPool>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include <functional>

#include <ferrous_migrate.h>

class QJsonObject;
class QSettings;

// Qt binding for the first-run migration service (`ferrous_migrate_ffi.dll`).
//
// Discovery and the consent plan run on demand on a dedicated one-thread pool
// because both read files. Nothing in the library writes; this bridge only
// records the user's answer in the shell's QSettings.
//
//   * `refresh()` calls `ferrous_migrate_discover_json` and
//     `ferrous_migrate_plan_json` and exposes the result: found/absent files,
//     counts, fields that will be dropped (by path), skipped/unsupported
//     sources, warnings, `blocking[]`, and the secret-free plan document
//     (`planJson`). No secret value is ever exposed here: the plan redacts them
//     and this bridge never reads the conversion documents out loud.
//   * `settingsJson(path)` / `collectionJson(path)` /
//     `layoutPlan(path)` are the conversions the import uses. The first two
//     contain secrets (they are the data to apply) and are only ever passed to
//     the engine; they are never logged or displayed. `layoutPlan()` is the
//     neutral dock plan (no secrets) and is applied through
//     DockLayoutController by `applyLayoutPlan()`.
//   * `importNow()` converts on the worker, applies the settings through
//     `EngineBridge::applySettingsAsync`, waits for the engine's
//     `settings_applied` / `settings_failed` event, then applies the collection
//     through `EngineBridge::setCollectionJson` and waits for the scene list to
//     reflect it. Success records the done flag; failure records nothing.
//   * `skipNow()` records the done flag permanently. The flag lives under
//     `migration/*` in the shell's normal QSettings; `--verify` injects an INI
//     beside the evidence so no operator profile is touched.
//
// The dock layout is applied after the settings and scene halves land:
// `applyLayoutPlan()` validates the plan, lets the dock controller snapshot and
// rebuild the workspace transactionally, and records a status line for the
// dialog (what was applied, what could not be carried).
//
// A missing DLL is not fatal: `available` stays false, `detail` lists the paths
// tried, and the dialog reports "migration bridge unavailable".
class EngineBridge;
class DockLayoutController;

class MigrateBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QString storagePath READ storagePath NOTIFY stateChanged)

    // ---- discovery --------------------------------------------------------
    Q_PROPERTY(bool busy READ busy NOTIFY stateChanged)
    Q_PROPERTY(bool found READ found NOTIFY discoveryChanged)
    Q_PROPERTY(QString configDir READ configDir NOTIFY discoveryChanged)
    Q_PROPERTY(bool configDirExists READ configDirExists NOTIFY discoveryChanged)
    Q_PROPERTY(bool envOverride READ envOverride NOTIFY discoveryChanged)
    Q_PROPERTY(QString activeProfile READ activeProfile NOTIFY discoveryChanged)
    Q_PROPERTY(QString activeCollection READ activeCollection NOTIFY discoveryChanged)
    Q_PROPERTY(QVariantList profiles READ profiles NOTIFY discoveryChanged)
    Q_PROPERTY(QVariantList collections READ collections NOTIFY discoveryChanged)
    Q_PROPERTY(QStringList notes READ notes NOTIFY discoveryChanged)
    Q_PROPERTY(QString discoverText READ discoverText NOTIFY discoveryChanged)

    // ---- plan -------------------------------------------------------------
    Q_PROPERTY(QString planJson READ planJson NOTIFY planChanged)
    Q_PROPERTY(bool canApply READ canApply NOTIFY planChanged)
    Q_PROPERTY(bool nothingToMigrate READ nothingToMigrate NOTIFY planChanged)
    Q_PROPERTY(QString planId READ planId NOTIFY planChanged)
    Q_PROPERTY(QVariantMap counts READ counts NOTIFY planChanged)
    Q_PROPERTY(QVariantList willDrop READ willDrop NOTIFY planChanged)
    Q_PROPERTY(QVariantList invalidFields READ invalidFields NOTIFY planChanged)
    Q_PROPERTY(QVariantList adjustedFields READ adjustedFields NOTIFY planChanged)
    Q_PROPERTY(QVariantList convertedFields READ convertedFields NOTIFY planChanged)
    Q_PROPERTY(QVariantList skippedSources READ skippedSources NOTIFY planChanged)
    Q_PROPERTY(QVariantList secrets READ secrets NOTIFY planChanged)
    Q_PROPERTY(QVariantList blocking READ blocking NOTIFY planChanged)
    Q_PROPERTY(QStringList warnings READ warnings NOTIFY planChanged)
    Q_PROPERTY(QVariantMap layout READ layout NOTIFY planChanged)
    Q_PROPERTY(QString settingsState READ settingsState NOTIFY planChanged)
    Q_PROPERTY(QString collectionState READ collectionState NOTIFY planChanged)
    Q_PROPERTY(QString settingsPath READ settingsPath NOTIFY planChanged)
    Q_PROPERTY(QString collectionPath READ collectionPath NOTIFY planChanged)
    Q_PROPERTY(QString planError READ planError NOTIFY planChanged)

    // ---- consent choices --------------------------------------------------
    Q_PROPERTY(bool wantSettings READ wantSettings WRITE setWantSettings NOTIFY choiceChanged)
    Q_PROPERTY(bool wantCollection READ wantCollection WRITE setWantCollection NOTIFY choiceChanged)
    Q_PROPERTY(bool overwriteRequired READ overwriteRequired NOTIFY choiceChanged)
    Q_PROPERTY(bool overwriteConfirmed READ overwriteConfirmed WRITE setOverwriteConfirmed
                   NOTIFY choiceChanged)
    Q_PROPERTY(bool canImport READ canImport NOTIFY choiceChanged)

    // ---- import -----------------------------------------------------------
    // idle | converting | settings | collection | applied | failed | skipped
    Q_PROPERTY(QString importState READ importState NOTIFY importChanged)
    Q_PROPERTY(QString importText READ importText NOTIFY importChanged)
    Q_PROPERTY(bool importSucceeded READ importSucceeded NOTIFY importChanged)

    // ---- dock layout apply ------------------------------------------------
    // The classic dock layout (the plan's `main`/`floating` tree) is applied
    // through DockLayoutController after the settings/collection halves land.
    // idle | applied | refused | unavailable
    Q_PROPERTY(QString layoutApplyState READ layoutApplyState NOTIFY layoutApplyChanged)
    Q_PROPERTY(QString layoutApplyText READ layoutApplyText NOTIFY layoutApplyChanged)
    Q_PROPERTY(bool layoutApplied READ layoutApplied NOTIFY layoutApplyChanged)
    Q_PROPERTY(QStringList layoutNotCarried READ layoutNotCarried NOTIFY layoutApplyChanged)
    Q_PROPERTY(QStringList layoutLimits READ layoutLimits CONSTANT)
    Q_PROPERTY(QString layoutApplyReport READ layoutApplyReport NOTIFY layoutApplyChanged)

    // ---- done flag --------------------------------------------------------
    Q_PROPERTY(bool done READ done NOTIFY doneChanged)
    Q_PROPERTY(QString doneReason READ doneReason NOTIFY doneChanged)
    Q_PROPERTY(QString doneAt READ doneAt NOTIFY doneChanged)
    Q_PROPERTY(bool autoPromptAllowed READ autoPromptAllowed NOTIFY stateChanged)

public:
    explicit MigrateBridge(EngineBridge *engine, DockLayoutController *layout,
                           QObject *parent = nullptr);
    ~MigrateBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }
    QString storagePath() const { return m_storagePath; }

    bool busy() const { return m_busy; }
    bool found() const { return m_found; }
    QString configDir() const { return m_configDir; }
    bool configDirExists() const { return m_configDirExists; }
    bool envOverride() const { return m_envOverride; }
    QString activeProfile() const { return m_activeProfile; }
    QString activeCollection() const { return m_activeCollection; }
    QVariantList profiles() const { return m_profiles; }
    QVariantList collections() const { return m_collections; }
    QStringList notes() const { return m_notes; }
    QString discoverText() const { return m_discoverText; }

    QString planJson() const { return m_planJson; }
    bool canApply() const { return m_canApply; }
    bool nothingToMigrate() const { return m_nothingToMigrate; }
    QString planId() const { return m_planId; }
    QVariantMap counts() const { return m_counts; }
    QVariantList willDrop() const { return m_willDrop; }
    QVariantList invalidFields() const { return m_invalidFields; }
    QVariantList adjustedFields() const { return m_adjustedFields; }
    QVariantList convertedFields() const { return m_convertedFields; }
    QVariantList skippedSources() const { return m_skippedSources; }
    QVariantList secrets() const { return m_secrets; }
    QVariantList blocking() const { return m_blocking; }
    QStringList warnings() const { return m_warnings; }
    QVariantMap layout() const { return m_layout; }
    QString settingsState() const { return m_settingsState; }
    QString collectionState() const { return m_collectionState; }
    QString settingsPath() const { return m_settingsPath; }
    QString collectionPath() const { return m_collectionPath; }
    QString planError() const { return m_planError; }

    bool wantSettings() const { return m_wantSettings; }
    void setWantSettings(bool want);
    bool wantCollection() const { return m_wantCollection; }
    void setWantCollection(bool want);
    bool overwriteRequired() const { return m_overwriteRequired; }
    bool overwriteConfirmed() const { return m_overwriteConfirmed; }
    void setOverwriteConfirmed(bool confirmed);
    bool canImport() const;

    QString importState() const { return m_importState; }
    QString importText() const { return m_importText; }
    bool importSucceeded() const { return m_importState == QLatin1String("applied"); }

    QString layoutApplyState() const { return m_layoutApplyState; }
    QString layoutApplyText() const { return m_layoutApplyText; }
    bool layoutApplied() const { return m_layoutApplyState == QLatin1String("applied"); }
    QStringList layoutNotCarried() const { return m_layoutNotCarried; }
    QString layoutApplyReport() const { return m_layoutApplyReport; }
    // The fixed limits of a KDDW projection of an egui layout (tab reordering,
    // side bars/collapsed groups, exact shares, simple mode, focus/scroll).
    static QStringList layoutLimits();

    bool done() const { return m_done; }
    QString doneReason() const { return m_doneReason; }
    QString doneAt() const { return m_doneAt; }
    bool autoPromptAllowed() const { return m_autoPromptAllowed; }

    // True when the shell may show the dialog without being asked: a legacy
    // profile was found, the migration has not been answered, the run is not an
    // evidence/benchmark run, and the dialog has not been offered yet.
    bool shouldAutoPrompt() const;

    // Discovery + plan on the worker. `autoPrompt` makes the first successful
    // startup refresh emit promptWanted() when shouldAutoPrompt() is true.
    Q_INVOKABLE void refresh(bool autoPrompt);
    Q_INVOKABLE bool startAutoPrompt();

    // The import. Refused without a plan that can apply, a chosen half, and the
    // overwrite confirmation when the engine already has scenes of its own.
    Q_INVOKABLE bool importNow();
    Q_INVOKABLE void skipNow();
    Q_INVOKABLE void clearImportResult();

    // Conversions. `settingsJson` / `collectionJson` contain secrets and are
    // for the import path only; `layoutPlan` is reported, never applied.
    Q_INVOKABLE QString settingsJson(const QString &path = QString()) const;
    Q_INVOKABLE QString collectionJson(const QString &path = QString()) const;
    Q_INVOKABLE QString layoutPlan(const QString &path = QString()) const;

    // Re-read the persisted answer (verify proof). True when a done flag exists.
    Q_INVOKABLE bool reloadDone();
    // Remove the persisted answer. Verify mode only.
    Q_INVOKABLE bool clearDone();

    // One-line diagnostics for --verify. Counts, paths and flags only: never a
    // secret value.
    Q_INVOKABLE QString verifyReport() const;
    // Number of times any known fixture secret appears in the plan document
    // (must stay 0). Verify mode only; 0 otherwise.
    Q_INVOKABLE int planSecretLeaks() const;
    // Writes a fixture legacy profile into `dir` (profiles/Default.json,
    // collections/Default.json, active.json), points FERROUS_CONFIG_DIR at it,
    // remembers its secrets and returns the directory. Verify mode only.
    Q_INVOKABLE QString writeFixtureForVerify(const QString &dir);
    // Re-run entry point used by Settings: clears the transient result, reloads
    // discovery/plan and returns true (the dialog is opened by the caller).
    Q_INVOKABLE bool prepareRerun();

    // Applies a `ferrous.layout.plan/1` document through DockLayoutController
    // and records the outcome for the dialog. Called by the import and by the
    // evidence run; idempotent (the controller rebuilds from the plan, so a
    // second call cannot duplicate or reorder docks).
    Q_INVOKABLE bool applyLayoutPlan(const QString &planJson);
    // The full plan converted with `ferrous_migrate_layout_json` during the
    // last successful refresh (empty when the crate refused the layout).
    Q_INVOKABLE QString layoutPlanJson() const { return m_fullLayoutPlanJson; }

    // Writes the classic-layout fixtures beside the migration fixture (an
    // arrangeable RON layout: two columns, a three-tab group, a floating
    // window, a closed panel, simple mode) plus the invalid plan used to prove
    // the rollback. Returns the directory. Verify mode only.
    Q_INVOKABLE QString writeLayoutFixturesForVerify(const QString &dir);
    Q_INVOKABLE QString validLayoutFixturePlan() const;
    Q_INVOKABLE QString invalidLayoutFixturePlan() const;

    // --verify helpers (only act with setVerifyMode(true)).
    void setVerifyMode(bool verify);
    void setAutoPromptAllowed(bool allowed);
    // Evidence runs keep the answer beside the layout fixture, never in the
    // operator's QSettings. Empty means the normal shell store.
    void setStoragePath(const QString &path);

signals:
    void stateChanged();
    void discoveryChanged();
    void planChanged();
    void choiceChanged();
    void importChanged();
    void doneChanged();
    void layoutApplyChanged();
    // Emitted once when a first-run answer is wanted and the dialog is allowed.
    void promptWanted();

private:
    void loadLibrary();
    void handleDiscovery(qint32 discoverCode, qint32 planCode, const QString &discoverJson,
                         const QString &planJson, const QString &layoutPlanJson,
                         const QString &error);
    void applyDiscovery(const QJsonObject &root);
    void applyPlan(const QJsonObject &root);
    void resetPlan();
    void handlePrepared(qint32 settingsCode, qint32 collectionCode,
                        const QString &settingsJson, const QString &collectionJson,
                        const QString &error);
    void proceedToCollection();
    void finishImport();
    void failImport(const QString &message);
    void pollCollection();
    void markDone(const QString &reason);
    void loadDone();
    void setImportState(const QString &state, const QString &text);
    void setLayoutApply(const QString &state, const QString &text);
    void resetLayoutApply();
    bool engineScenesBeyondDefault();
    QStringList engineSceneNames() const;
    QString takeError() const;
    QSettings *makeSettings() const;

    EngineBridge *m_engine = nullptr;
    DockLayoutController *m_layoutController = nullptr;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    bool m_abiOk = false;
    bool m_verifyMode = false;
    bool m_autoPromptAllowed = false;
    bool m_promptOffered = false;
    QString m_storagePath;

    quint32 (*m_abiVersionFn)() = nullptr;
    const char *(*m_versionStringFn)() = nullptr;
    void (*m_stringFreeFn)(char *) = nullptr;
    const char *(*m_lastErrorFn)() = nullptr;
    qint32 (*m_discoverFn)(char **) = nullptr;
    qint32 (*m_planFn)(const char *, const char *, char **) = nullptr;
    qint32 (*m_settingsFn)(const char *, char **) = nullptr;
    qint32 (*m_collectionFn)(const char *, char **) = nullptr;
    qint32 (*m_layoutFn)(const char *, char **) = nullptr;

    QThreadPool m_pool;

    bool m_busy = false;
    bool m_pendingPrompt = false;
    bool m_found = false;
    QString m_configDir;
    bool m_configDirExists = false;
    bool m_envOverride = false;
    QString m_activeProfile;
    QString m_activeCollection;
    QVariantList m_profiles;
    QVariantList m_collections;
    QStringList m_notes;
    QString m_discoverText;
    QString m_discoveryJson;

    QString m_planJson;
    bool m_canApply = false;
    bool m_nothingToMigrate = true;
    QString m_planId;
    QString m_fullLayoutPlanJson;
    QString m_layoutApplyState = QStringLiteral("idle");
    QString m_layoutApplyText;
    QString m_layoutApplyReport;
    QStringList m_layoutNotCarried;
    QString m_validFixturePlan;
    QString m_invalidFixturePlan;
    QString m_settingsFingerprint;
    QString m_collectionFingerprint;
    QVariantMap m_counts;
    QVariantList m_willDrop;
    QVariantList m_invalidFields;
    QVariantList m_adjustedFields;
    QVariantList m_convertedFields;
    QVariantList m_skippedSources;
    QVariantList m_secrets;
    QVariantList m_blocking;
    QStringList m_warnings;
    QVariantMap m_layout;
    QString m_settingsState = QStringLiteral("missing");
    QString m_collectionState = QStringLiteral("missing");
    QString m_settingsPath;
    QString m_collectionPath;
    QString m_planError;

    bool m_wantSettings = true;
    bool m_wantCollection = true;
    bool m_overwriteRequired = false;
    bool m_overwriteConfirmed = false;

    QString m_importState = QStringLiteral("idle");
    QString m_importText;

    bool m_applySettings = false;
    bool m_applyCollection = false;
    QString m_pendingSettingsJson;
    QString m_pendingCollectionJson;
    QStringList m_expectedScenes;
    int m_collectionTicks = 0;

    QTimer m_applyTimeout;
    QTimer m_collectionTimer;

    // Fixture secrets known to --verify. Never logged.
    QStringList m_fixtureSecrets;

    bool m_done = false;
    QString m_doneReason;
    QString m_doneAt;
};
