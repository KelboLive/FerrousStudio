#pragma once

#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QThreadPool>
#include <QVariantList>
#include <QVariantMap>

#include <functional>

#include <ferrous_obsimport.h>

// Qt binding for the "Import from OBS" service (`ferrous_obsimport_ffi.dll`).
//
// This is the discovery/preview half of the import wizard:
//
//   * `detect()` / `scan(root)` list the OBS data folders, scene collections and
//     profiles (read-only: the crate never writes into OBS's folders);
//   * `selectCollection(index)` / `importFile(path)` import ONE collection on a
//     worker thread and keep the returned collection JSON in memory. It is a
//     preview only: `confirmImport()` is the single call that hands the
//     document to `ferrous_engine_set_collection` through EngineBridge;
//   * `applyProfile(index)` is a separate, explicit choice. It calls
//     `ferrous_obs_apply_profile_onto` with the engine's current settings and
//     queues the result through `ferrous_engine_apply_settings_async`. The
//     imported stream key is never read by the crate; the only key in the
//     result is the one already in the engine document, inside `settings`.
//
// Threading: file I/O and JSON parsing run on a dedicated one-thread QThreadPool.
// Results are posted back with a queued invoke on `this`, so a result that
// arrives after destruction is discarded. The destructor clears the pool and
// waits for the worker before the library is released.
//
// A missing DLL is not fatal: `available` stays false, `detail` lists the paths
// tried, and the dialog reports "OBS import bridge unavailable".
class EngineBridge;

class ObsImportBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)

    // ---- discovery --------------------------------------------------------
    Q_PROPERTY(bool busy READ busy NOTIFY stateChanged)
    Q_PROPERTY(bool installFound READ installFound NOTIFY installChanged)
    Q_PROPERTY(QString installRoot READ installRoot NOTIFY installChanged)
    Q_PROPERTY(QVariantList collections READ collections NOTIFY installChanged)
    Q_PROPERTY(QVariantList profiles READ profiles NOTIFY installChanged)
    Q_PROPERTY(int collectionIndex READ collectionIndex NOTIFY installChanged)
    Q_PROPERTY(QString detectText READ detectText NOTIFY installChanged)

    // ---- preview ----------------------------------------------------------
    Q_PROPERTY(bool hasReport READ hasReport NOTIFY reportChanged)
    Q_PROPERTY(QString reportName READ reportName NOTIFY reportChanged)
    Q_PROPERTY(QVariantMap counts READ counts NOTIFY reportChanged)
    Q_PROPERTY(QVariantList sources READ sources NOTIFY reportChanged)
    Q_PROPERTY(QVariantList unsupported READ unsupported NOTIFY reportChanged)
    Q_PROPERTY(QVariantList skipped READ skipped NOTIFY reportChanged)
    Q_PROPERTY(QStringList warnings READ warnings NOTIFY reportChanged)
    Q_PROPERTY(QString reportSummary READ reportSummary NOTIFY reportChanged)
    Q_PROPERTY(QString reportError READ reportError NOTIFY reportChanged)
    Q_PROPERTY(QString previewPath READ previewPath NOTIFY reportChanged)
    Q_PROPERTY(int mappedCount READ mappedCount NOTIFY reportChanged)
    Q_PROPERTY(int unsupportedCount READ unsupportedCount NOTIFY reportChanged)

    // ---- confirm ----------------------------------------------------------
    // idle | imported | failed
    Q_PROPERTY(QString importState READ importState NOTIFY importChanged)
    Q_PROPERTY(QString importText READ importText NOTIFY importChanged)
    Q_PROPERTY(bool imported READ imported NOTIFY importChanged)

    // ---- profile (separate choice) ---------------------------------------
    // idle | applying | applied | failed
    Q_PROPERTY(QString profileState READ profileState NOTIFY profileChanged)
    Q_PROPERTY(QString profileText READ profileText NOTIFY profileChanged)
    Q_PROPERTY(QStringList profileApplied READ profileApplied NOTIFY profileChanged)
    Q_PROPERTY(QStringList profileWarnings READ profileWarnings NOTIFY profileChanged)

public:
    explicit ObsImportBridge(EngineBridge *engine, QObject *parent = nullptr);
    ~ObsImportBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }

    bool busy() const { return m_busy; }
    bool installFound() const { return m_installFound; }
    QString installRoot() const { return m_installRoot; }
    QVariantList collections() const { return m_collections; }
    QVariantList profiles() const { return m_profiles; }
    int collectionIndex() const { return m_collectionIndex; }
    QString detectText() const { return m_detectText; }

    bool hasReport() const { return !m_pendingCollectionJson.isEmpty(); }
    QString reportName() const { return m_reportName; }
    QVariantMap counts() const { return m_counts; }
    QVariantList sources() const { return m_sources; }
    QVariantList unsupported() const { return m_unsupported; }
    QVariantList skipped() const { return m_skipped; }
    QStringList warnings() const { return m_warnings; }
    QString reportSummary() const { return m_reportSummary; }
    QString reportError() const { return m_reportError; }
    QString previewPath() const { return m_previewPath; }
    int mappedCount() const { return m_mappedCount; }
    int unsupportedCount() const { return m_unsupportedCount; }

    QString importState() const { return m_importState; }
    QString importText() const { return m_importText; }
    bool imported() const { return m_importState == QLatin1String("imported"); }

    QString profileState() const { return m_profileState; }
    QString profileText() const { return m_profileText; }
    QStringList profileApplied() const { return m_profileApplied; }
    QStringList profileWarnings() const { return m_profileWarnings; }

    // Discovery. Both run on the worker thread.
    Q_INVOKABLE void detect();
    Q_INVOKABLE void scan(const QString &rootPath);

    // Preview one collection. `selectCollection` uses the detected/scan list.
    Q_INVOKABLE bool selectCollection(int index);
    Q_INVOKABLE bool importFile(const QString &path);
    Q_INVOKABLE void clearPreview();

    // The ONLY call that changes the live collection. Refused without a
    // preview, an unavailable bridge, or when the engine rejects the document.
    Q_INVOKABLE bool confirmImport();

    // Separate choice: apply the detected OBS profile onto the current engine
    // settings and queue the result for apply_settings_async.
    Q_INVOKABLE bool applyProfile(int index);

    // One-line diagnostics for --verify (counts and paths, never credentials).
    Q_INVOKABLE QString report() const;

    // --verify helpers (only act with setVerifyMode(true)).
    void setVerifyMode(bool verify) { m_verifyMode = verify; }
    // Writes a small OBS scene collection with deliberately unsupported items
    // into `dir`; returns the path, or an empty string outside verify mode.
    Q_INVOKABLE QString writeFixtureForVerify(const QString &dir);

signals:
    void stateChanged();
    void installChanged();
    void reportChanged();
    void importChanged();
    void profileChanged();

private:
    void loadLibrary();
    void handleDetect(qint32 code, const QString &json, const QString &error);
    void handleImport(qint32 code, const QString &json, const QString &error);
    void handleProfile(qint32 code, const QString &json, const QString &error);
    QString takeError() const;

    EngineBridge *m_engine = nullptr;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    bool m_abiOk = false;
    bool m_verifyMode = false;

    quint32 (*m_abiVersionFn)() = nullptr;
    const char *(*m_versionStringFn)() = nullptr;
    void (*m_stringFreeFn)(char *) = nullptr;
    const char *(*m_lastErrorFn)() = nullptr;
    qint32 (*m_detectFn)(char **) = nullptr;
    qint32 (*m_scanFn)(const char *, char **) = nullptr;
    qint32 (*m_importFileFn)(const char *, char **) = nullptr;
    qint32 (*m_applyProfileOntoFn)(const char *, const char *, char **) = nullptr;

    QThreadPool m_pool;

    bool m_busy = false;
    bool m_installFound = false;
    QString m_installRoot;
    QVariantList m_collections;
    QVariantList m_profiles;
    int m_collectionIndex = -1;
    QString m_detectText;

    QString m_pendingCollectionJson;
    QString m_reportName;
    QVariantMap m_counts;
    QVariantList m_sources;
    QVariantList m_unsupported;
    QVariantList m_skipped;
    QStringList m_warnings;
    QString m_reportSummary;
    QString m_reportError;
    QString m_previewPath;
    int m_mappedCount = 0;
    int m_unsupportedCount = 0;

    QString m_importState = QStringLiteral("idle");
    QString m_importText;

    QString m_profileState = QStringLiteral("idle");
    QString m_profileText;
    QStringList m_profileApplied;
    QStringList m_profileWarnings;
};
