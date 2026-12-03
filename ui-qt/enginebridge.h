#pragma once

#include <QElapsedTimer>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>

#include <ferrous.h>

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

    int eventCount() const { return m_eventCount; }
    int droppedEvents() const { return m_droppedEvents; }
    QString lastEvent() const { return m_lastEvent; }
    QString lastEventKind() const { return m_lastEventKind; }
    bool lastEventError() const { return m_lastEventError; }
    QStringList eventLog() const { return m_eventLog; }

    // Re-run discovery: destroys the current engine, reloads the DLL, verifies
    // the ABI and creates a fresh engine. Exposed as the status-bar Re-scan.
    // destroy() joins an in-flight async start/apply before returning.
    Q_INVOKABLE void probe();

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
    void eventLogged(const QString &kind, const QString &message, bool error);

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

    void reset();
    void fail(const QString &status, const QString &detail);
    void startEngine();
    void beginSettingsApply();
    void applyDefaultCollection();
    QString prepareSettingsDocument(bool *needsRetry = nullptr);
    void refreshStatus();
    void updateStatus();
    void pollEvents();
    void handleEvent(const FerrousEvent &event, const QString &payload);
    void appendEventLog(const QString &kind, const QString &message, bool error);
    QString engineError() const;
    QString threadError() const;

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

    FerrousEngine *m_engine = nullptr;
    QTimer m_statsTimer;
    QTimer m_pollTimer;
    QTimer m_settingsRetry;
    QTimer m_collectionRetry;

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
    QString m_state;
    int m_sceneCount = 0;
    double m_engineFps = 0.0;
    bool m_ready = false;
    bool m_asyncStart = false;
    bool m_settingsPending = false;
    int m_settingsRetryCount = 0;
    int m_collectionRetryCount = 0;

    QStringList m_eventLog;
    QString m_lastEvent;
    QString m_lastEventKind;
    bool m_lastEventError = false;
    int m_eventCount = 0;
    int m_droppedEvents = 0;

    QElapsedTimer m_windowShownClock;
    QElapsedTimer m_appClock;
    bool m_windowShown = false;
    qint64 m_windowShownAtMs = -1;
    qint64 m_firstFrameMs = -1;
    qint64 m_asyncStartMs = -1;
    qint64 m_asyncStartAtMs = -1;
};
