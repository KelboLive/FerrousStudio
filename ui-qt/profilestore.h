#pragma once

#include <QByteArray>
#include <QHash>
#include <QJsonObject>
#include <QObject>
#include <QSet>
#include <QString>
#include <QTimer>

class QLockFile;

// The shell's own settings/scene store, separate from the classic egui store.
//
// Root: FERROUS_QT_PROFILE_DIR when set (verify/bench and portable runs),
// otherwise QStandardPaths::AppDataLocation, which resolves to
// %APPDATA%\Ferrous\Ferrous Studio Qt Shell. Layout (same names as the classic
// library, so a file can be copied between the two):
//
//   profiles/<name>.json          Settings document
//   collections/<name>.json       SceneCollection document
//   active.json                   { "profile": "...", "collection": "..." }
//   profile-state.json            shell manifest: store_format, origin,
//                                 engine build, SHA-256 per owned file
//   qt-shell.lock                 one-writer lock
//
// It never writes %APPDATA%\Ferrous Studio. One writer: the shell's
// EngineBridge owns the only instance; the lock makes a second Qt shell
// read-only. All writes are QSaveFile (temp + replace) with the previous file
// kept as .json.bak; a file this store did not write last is never overwritten
// (the new document forks to "<name> (Qt).json" instead).
//
// See docs/DESIGN-PERSISTENCE.md for the lifecycle and the crash contract.
class ProfileStore : public QObject
{
    Q_OBJECT

public:
    explicit ProfileStore(QObject *parent = nullptr);
    explicit ProfileStore(const QString &root, QObject *parent = nullptr);
    ~ProfileStore() override;

    // Directories, lock, manifest, active pair, settings and collection.
    // Always succeeds in the sense that the shell can run; problems become
    // readOnly()/warning() and the defaults.
    bool open();

    bool readOnly() const { return m_readOnly; }
    QString root() const { return m_root; }
    QString warning() const { return m_lastWarning; }

    // "{}" when no settings file exists or it was corrupt; the settings document
    // to apply at engine start otherwise.
    QString settingsDocument() const;
    // Empty when no (usable) collection file exists: the engine keeps its own
    // default collection instead.
    QString collectionDocument() const;
    bool hasSettingsDocument() const { return m_settingsFileLoaded; }

    QString activeProfileName() const { return m_profileName; }
    QString activeCollectionName() const { return m_collectionName; }
    QString origin() const { return m_origin; } // fresh | migrated | adopted
    QString settingsPath() const;
    QString collectionPath() const;
    QString manifestPath() const;
    QString storeFormatText() const;

    // The engine build string recorded in the manifest (cross-version guard).
    void setEngineVersion(const QString &version);

    // Startup apply: the shell is applying the loaded documents. Notes only
    // rebase the in-memory baseline; nothing is written until the window closes.
    void beginStartupApply();
    void endStartupApply();
    void rebaseSettings(const QString &engineJson);
    void rebaseCollection(const QString &engineJson);

    // Debounced saves from the engine's authoritative documents.
    void noteSettingsApplied(const QString &engineJson);   // 1000 ms
    void noteCollectionChanged(const QString &engineJson); // 2000 ms

    // Migration: suppress debounced writes while the converted documents are
    // applied, then adopt them under the classic active names.
    void beginAdoption();
    void cancelAdoption();
    // Empty settingsJson/collectionJson means "leave that half as it is".
    bool adopt(const QString &profile, const QString &collection,
               const QString &settingsJson, const QString &collectionJson);

    // Write any pending documents now. Never calls the FFI. Returns false when
    // a write failed (the pending document is kept for the next attempt).
    bool flush(QString *error = nullptr);

signals:
    void warningRaised(const QString &text);

private:
    void resolveRoot(const QString &explicitRoot);
    void prepareDirs();
    bool acquireLock();
    void loadManifest();
    void loadActive();
    void loadSettings();
    void loadCollection();
    void loadDocument(const QString &kind, const QString &path, bool tryBackup,
                      QByteArray *current, QByteArray *baseline, bool *loaded,
                      bool *foreign, bool *recoveredFromBackup, bool *fileExisted);
    void writeManifest();
    void maybePreservePreVersion(const QString &path);
    bool writeActive();
    bool writeAtomic(const QString &path, const QByteArray &bytes, bool keepBackup);
    bool copyBad(const QString &path);
    QString targetPath(const QString &dir, const QString &name, bool foreign,
                       bool corruptAtLoad, const QString &relativeDir);
    QString forkName(const QString &dir, const QString &name);
    bool writeSettings(const QByteArray &bytes, QString *error);
    bool writeCollection(const QByteArray &bytes, QString *error);
    bool recordWritten(const QString &relativePath, const QByteArray &bytes,
                       const QString &writer);
    void warnOnce(const QString &key, const QString &text);
    QString relative(const QString &path) const;
    QString sanitizeName(const QString &name) const;
    QStringList listNames(const QString &dir) const;
    static QByteArray canonical(const QByteArray &bytes);
    static QByteArray readAll(const QString &path, bool *ok = nullptr);
    static QByteArray sha256(const QByteArray &bytes);
    static bool isForeignDocument(const QByteArray &bytes, bool settings);

    QString m_root;
    QString m_profilesDir;
    QString m_collectionsDir;
    QString m_profileName = QStringLiteral("Default");
    QString m_collectionName = QStringLiteral("Default");
    QString m_origin = QStringLiteral("fresh");
    QString m_engineVersion;
    QString m_manifestEngine;
    QString m_appVersion;
    int m_storeFormat = 1;
    bool m_readOnly = false;
    bool m_settingsFileLoaded = false;
    bool m_settingsForeign = false;
    bool m_collectionForeign = false;
    bool m_settingsFromBackup = false;
    bool m_settingsCorruptAtLoad = false;
    bool m_collectionCorruptAtLoad = false;
    bool m_startupApply = false;
    bool m_adopting = false;
    QSet<QString> m_versionCopied;

    QByteArray m_settingsCurrent = QByteArrayLiteral("{}");
    QByteArray m_settingsBaseline = QByteArrayLiteral("{}");
    QByteArray m_collectionCurrent;
    QByteArray m_collectionBaseline;
    QByteArray m_pendingSettings;
    QByteArray m_pendingCollection;
    bool m_settingsPending = false;
    bool m_collectionPending = false;

    QJsonObject m_records; // relative path -> { sha256, bytes, writer }
    QSet<QString> m_warned;
    QString m_lastWarning;

    QLockFile *m_lock = nullptr;
    QTimer m_settingsTimer;
    QTimer m_collectionTimer;
};
