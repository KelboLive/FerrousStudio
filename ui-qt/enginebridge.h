#pragma once

#include <QLibrary>
#include <QObject>
#include <QString>
#include <QTimer>

#include <ferrous.h>

// Runtime bridge to the Rust engine FFI (ferrous_ffi.dll).
//
// The shell must run without the DLL, so EngineBridge only loads it when it is
// present, resolves every entry point it uses explicitly, verifies the ABI, and
// then creates one engine instance with defaults. A missing/incomplete DLL or a
// failed engine start is reported in the toolbar/status bar and is never fatal.
//
// Lookup order:
//   1. FERROUS_FFI_DLL (or the FERRROUS_FFI_DLL spelling from the task brief)
//   2. <exe dir>\ferrous_ffi.dll
//   3. <exe dir>\..\..\target\release\ferrous_ffi.dll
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
    Q_PROPERTY(bool loaded READ loaded NOTIFY statusChanged)
    Q_PROPERTY(bool ready READ ready NOTIFY statusChanged)
    Q_PROPERTY(bool running READ running NOTIFY statusChanged)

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

    bool loaded() const { return m_library != nullptr; }
    bool ready() const { return m_ready; }
    bool running() const { return m_engine != nullptr; }

    // Re-run discovery: destroys the current engine, reloads the DLL, verifies
    // the ABI and creates a fresh engine. Exposed as the status-bar Re-scan.
    Q_INVOKABLE void probe();

signals:
    void statusChanged();

private:
    using VersionStringFn = const char *(*)();
    using AbiVersionFn = quint32 (*)();
    using CreateFn = FerrousEngine *(*)();
    using DestroyFn = void (*)(FerrousEngine *);
    using ApplySettingsFn = qint32 (*)(FerrousEngine *, const char *);
    using SettingsJsonFn = qint32 (*)(FerrousEngine *, char **);
    using SetCollectionFn = qint32 (*)(FerrousEngine *, const char *);
    using CollectionJsonFn = qint32 (*)(FerrousEngine *, char **);
    using SceneCountFn = quint32 (*)(FerrousEngine *);
    using StatusJsonFn = qint32 (*)(FerrousEngine *, char **);
    using LastErrorFn = qint32 (*)(FerrousEngine *, char **);
    using RendererFn = qint32 (*)(FerrousEngine *, char **);
    using StringFreeFn = void (*)(char *);
    using ThreadLastErrorFn = qint32 (*)(char *, size_t);

    void reset();
    void fail(const QString &status, const QString &detail);
    void startEngine();
    void refreshStatus();
    void updateStatus();
    QString engineError() const;
    QString threadError() const;

    QLibrary *m_library = nullptr;
    VersionStringFn m_versionString = nullptr;
    AbiVersionFn m_abiVersion = nullptr;
    CreateFn m_create = nullptr;
    DestroyFn m_destroy = nullptr;
    ApplySettingsFn m_applySettings = nullptr;
    SettingsJsonFn m_settingsJson = nullptr;
    SetCollectionFn m_setCollection = nullptr;
    CollectionJsonFn m_collectionJson = nullptr;
    SceneCountFn m_sceneCountFn = nullptr;
    StatusJsonFn m_statusJsonFn = nullptr;
    LastErrorFn m_lastErrorFn = nullptr;
    RendererFn m_rendererFn = nullptr;
    StringFreeFn m_stringFree = nullptr;
    ThreadLastErrorFn m_threadLastError = nullptr;

    FerrousEngine *m_engine = nullptr;
    QTimer m_statsTimer;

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
    int m_sceneCount = 0;
    double m_engineFps = 0.0;
    bool m_ready = false;
};
