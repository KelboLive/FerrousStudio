#pragma once

#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>

#include <ferrous_diagnostics.h>

// Qt binding for the support bundle (`ferrous_diagnostics_ffi.dll`).
//
// The consent model is part of the API:
//
//   1. `preview()` calls `ferrous_diag_preview_json` with the config built from
//      the live Settings document and shows every member, its uncompressed
//      size, the redacted field names and the warnings. It writes nothing and
//      creates no folder.
//   2. `writeBundle()` is refused unless a preview of the SAME config exists.
//      It calls `ferrous_diag_write_bundle`, which never overwrites a file.
//   3. `reveal()` opens Explorer with the new .zip selected. Nothing is ever
//      uploaded, mailed or attached.
//
// The settings document is passed as JSON (not logged); the crate redacts it
// before it enters the archive and refuses to write if a known secret is still
// present. This bridge never builds a log line from a settings value.
class EngineBridge;
class ConfigBridge;

class DiagnosticsBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)

    // ---- preview ----------------------------------------------------------
    // idle | preview | written | error
    Q_PROPERTY(QString state READ state NOTIFY previewChanged)
    Q_PROPERTY(bool previewing READ previewing NOTIFY previewChanged)
    Q_PROPERTY(bool writing READ writing NOTIFY previewChanged)
    Q_PROPERTY(QVariantList files READ files NOTIFY previewChanged)
    Q_PROPERTY(QStringList redacted READ redacted NOTIFY previewChanged)
    Q_PROPERTY(QStringList warnings READ warnings NOTIFY previewChanged)
    Q_PROPERTY(int fileCount READ fileCount NOTIFY previewChanged)
    Q_PROPERTY(int totalBytes READ totalBytes NOTIFY previewChanged)
    Q_PROPERTY(int maxArchiveBytes READ maxArchiveBytes NOTIFY previewChanged)
    Q_PROPERTY(QString totalText READ totalText NOTIFY previewChanged)
    Q_PROPERTY(QString outputPath READ outputPath NOTIFY previewChanged)
    Q_PROPERTY(QString writtenPath READ writtenPath NOTIFY previewChanged)
    Q_PROPERTY(QString errorText READ errorText NOTIFY previewChanged)
    Q_PROPERTY(QString notes READ notes WRITE setNotes NOTIFY notesChanged)
    Q_PROPERTY(bool canWrite READ canWrite NOTIFY previewChanged)

public:
    explicit DiagnosticsBridge(EngineBridge *engine, ConfigBridge *config,
                               QObject *parent = nullptr);
    ~DiagnosticsBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }

    QString state() const { return m_state; }
    bool previewing() const { return m_previewing; }
    bool writing() const { return m_writing; }
    QVariantList files() const { return m_files; }
    QStringList redacted() const { return m_redacted; }
    QStringList warnings() const { return m_warnings; }
    int fileCount() const { return m_files.size(); }
    int totalBytes() const { return m_totalBytes; }
    int maxArchiveBytes() const { return m_maxArchiveBytes; }
    QString totalText() const;
    QString outputPath() const { return m_outputPath; }
    QString writtenPath() const { return m_writtenPath; }
    QString errorText() const { return m_errorText; }
    QString notes() const { return m_notes; }
    void setNotes(const QString &notes);
    bool canWrite() const;

    // Consent preview. Writes nothing (not even the output folder).
    Q_INVOKABLE bool preview();
    // Writes one bundle after a preview of the same config. Never overwrites.
    Q_INVOKABLE bool writeBundle();
    // Explorer /select on the written bundle.
    Q_INVOKABLE bool reveal();
    // Returns to the preview state (discards the written path display).
    Q_INVOKABLE void clear();

    Q_INVOKABLE QString report() const;

    // ---- --verify helpers (only act with setVerifyMode(true)) -------------
    void setVerifyMode(bool verify) { m_verifyMode = verify; }
    void setOutputDir(const QString &dir) { m_outputDir = dir; }
    // Writes the fixture settings document (with a known fake key) and points
    // the config at it as `settings_path`.
    Q_INVOKABLE QString writeSettingsFixtureForVerify(const QString &dir);
    // Compares the archive member list with the previewed list and scans every
    // extracted member and the preview JSON for the fixture key. Verify only.
    Q_INVOKABLE QString verifyBundleScan();

signals:
    void stateChanged();
    void previewChanged();
    void notesChanged();

private:
    void loadLibrary();
    QString buildConfig();
    bool runPreview(const QString &config, int *errorCode, QString *errorText);
    QString takeError() const;

    EngineBridge *m_engine = nullptr;
    ConfigBridge *m_config = nullptr;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    bool m_abiOk = false;
    bool m_verifyMode = false;
    QString m_verifySettingsPath;

    quint32 (*m_abiVersionFn)() = nullptr;
    const char *(*m_versionStringFn)() = nullptr;
    const char *(*m_lastErrorFn)() = nullptr;
    void (*m_stringFreeFn)(char *) = nullptr;
    qint32 (*m_previewFn)(const char *, char **) = nullptr;
    qint32 (*m_writeFn)(const char *, char **) = nullptr;

    QString m_outputDir;
    QString m_notes;
    // The engine log passed as `log_path`. Filled by buildConfig() so report()
    // can name it without another FFI call.
    QString m_logPath;

    QString m_previewConfig;
    QString m_previewJson;
    QString m_state = QStringLiteral("idle");
    bool m_previewing = false;
    bool m_writing = false;
    QVariantList m_files;
    QStringList m_redacted;
    QStringList m_warnings;
    int m_totalBytes = 0;
    int m_maxArchiveBytes = 0;
    QString m_outputPath;
    QString m_writtenPath;
    QString m_errorText;
    bool m_existsRetry = false;
};
