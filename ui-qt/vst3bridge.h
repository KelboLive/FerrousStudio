#pragma once

#include "vst3editorhost.h"
#include "vst3models.h"

#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>

#include <ferrous_vst3.h>

class QAbstractItemModel;
class QQuickItem;

// Qt binding for `ferrous_vst3_ffi.dll` (see crates/ferrous-vst3-ffi/README.md).
//
//   * loads the DLL with QLibrary and resolves every entry point explicitly;
//   * scans on the Qt thread pool (loading plugin binaries must not block the
//     GUI), parses the JSON and frees every returned string with
//     ferrous_vst3_string_free;
//   * loads one plugin on the GUI thread, mirrors parameters into the bounded
//     Vst3ParamModel, exposes programs and save/load state;
//   * owns the Vst3EditorHost (a Win32 child HWND) and calls every
//     editor_* entry point from the GUI thread only;
//   * closes the editor before destroying a plugin.
//
// A missing/incomplete DLL is not fatal: `available` stays false, `detail`
// lists the tried paths, and the rest of the shell behaves as before.
class Vst3Bridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(bool loaded READ loaded NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY stateChanged)

    // ---- scan / plugin list ----------------------------------------------
    Q_PROPERTY(bool scanning READ scanning NOTIFY scanChanged)
    Q_PROPERTY(QString scanStatus READ scanStatus NOTIFY scanChanged)
    Q_PROPERTY(int pluginCount READ pluginCount NOTIFY pluginsChanged)
    Q_PROPERTY(QAbstractItemModel *plugins READ plugins CONSTANT)
    Q_PROPERTY(int selectedIndex READ selectedIndex NOTIFY selectionChanged)
    Q_PROPERTY(QString selectedLabel READ selectedLabel NOTIFY selectionChanged)
    Q_PROPERTY(QString searchPathText READ searchPathText NOTIFY stateChanged)

    // ---- loaded plugin ----------------------------------------------------
    Q_PROPERTY(bool pluginLoaded READ loaded NOTIFY pluginChanged)
    Q_PROPERTY(QString pluginName READ pluginName NOTIFY pluginChanged)
    Q_PROPERTY(QString pluginVendor READ pluginVendor NOTIFY pluginChanged)
    Q_PROPERTY(QString pluginCategory READ pluginCategory NOTIFY pluginChanged)
    Q_PROPERTY(QString pluginPath READ pluginPath NOTIFY pluginChanged)
    Q_PROPERTY(QString pluginCid READ pluginCid NOTIFY pluginChanged)
    Q_PROPERTY(bool hasEditor READ hasEditor NOTIFY pluginChanged)
    Q_PROPERTY(bool editorAvailable READ editorAvailable NOTIFY pluginChanged)
    Q_PROPERTY(QString editorError READ editorError NOTIFY pluginChanged)

    // ---- parameters / programs / state -----------------------------------
    Q_PROPERTY(int paramCount READ paramCount NOTIFY paramsChanged)
    Q_PROPERTY(QAbstractItemModel *params READ paramsModel CONSTANT)
    Q_PROPERTY(int programCount READ programCount NOTIFY programsChanged)
    Q_PROPERTY(QVariantList programs READ programs NOTIFY programsChanged)
    Q_PROPERTY(int currentProgram READ currentProgram NOTIFY programsChanged)
    Q_PROPERTY(QString programListName READ programListName NOTIFY programsChanged)
    Q_PROPERTY(bool hasPrograms READ hasPrograms NOTIFY programsChanged)
    Q_PROPERTY(QString statePath READ statePath NOTIFY stateChanged)
    Q_PROPERTY(QString stateStatus READ stateStatus NOTIFY stateChanged)

    // ---- editor host ------------------------------------------------------
    Q_PROPERTY(bool editorAttached READ editorAttached NOTIFY editorChanged)
    Q_PROPERTY(bool editorOpen READ editorOpen NOTIFY editorChanged)
    Q_PROPERTY(bool editorCovered READ editorCovered WRITE setEditorCovered NOTIFY editorChanged)
    Q_PROPERTY(bool editorFloating READ editorFloating NOTIFY editorChanged)
    Q_PROPERTY(bool editorResizable READ editorResizable NOTIFY editorChanged)
    Q_PROPERTY(QString editorStatus READ editorStatus NOTIFY editorChanged)
    Q_PROPERTY(QString editorSizeText READ editorSizeText NOTIFY editorChanged)
    Q_PROPERTY(QString editorDpiText READ editorDpiText NOTIFY editorChanged)
    Q_PROPERTY(QString editorMappingText READ editorMappingText NOTIFY editorChanged)

public:
    explicit Vst3Bridge(QObject *parent = nullptr);
    ~Vst3Bridge() override;

    bool available() const;
    bool loaded() const { return m_plugin != nullptr; }
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString detail() const { return m_detail; }
    QString lastError() const { return m_lastError; }

    bool scanning() const { return m_scanning; }
    QString scanStatus() const { return m_scanStatus; }
    int pluginCount() const { return m_plugins.count(); }
    QAbstractItemModel *plugins() { return &m_plugins; }
    int selectedIndex() const { return m_selectedIndex; }
    QString selectedLabel() const;
    QString searchPathText() const { return m_searchPathText; }

    QString pluginName() const { return m_pluginName; }
    QString pluginVendor() const { return m_pluginVendor; }
    QString pluginCategory() const { return m_pluginCategory; }
    QString pluginPath() const { return m_pluginPath; }
    QString pluginCid() const { return m_pluginCid; }
    bool hasEditor() const { return m_hasEditor; }
    bool editorAvailable() const { return m_hasEditor && m_editorError.isEmpty(); }
    QString editorError() const { return m_editorError; }

    int paramCount() const { return m_params.count(); }
    QAbstractItemModel *paramsModel() { return &m_params; }
    int programCount() const { return static_cast<int>(m_programs.size()); }
    QVariantList programs() const { return m_programs; }
    int currentProgram() const { return m_currentProgram; }
    QString programListName() const { return m_programListName; }
    bool hasPrograms() const { return m_hasPrograms; }
    QString statePath() const { return m_statePath; }
    QString stateStatus() const { return m_stateStatus; }

    bool editorAttached() const { return m_editor.attached(); }
    bool editorOpen() const { return m_editor.isOpen(); }
    bool editorCovered() const { return m_editor.covered(); }
    bool editorFloating() const { return m_editor.floating(); }
    bool editorResizable() const { return m_editor.resizable(); }
    QString editorStatus() const { return m_editor.status(); }
    QString editorSizeText() const { return m_editor.sizeText(); }
    QString editorDpiText() const { return m_editor.dpiText(); }
    QString editorMappingText() const { return m_editor.mappingText(); }

    // Before the QML engine loads: where to persist the last saved plugin
    // state and where PrintWindow captures go.
    void setStatePath(const QString &path);
    void setShotsDir(const QString &dir);
    void setSearchPaths(const QStringList &paths);

    // ---- commands (GUI thread) -------------------------------------------
    Q_INVOKABLE void rescan();
    Q_INVOKABLE void scanPaths(const QStringList &paths);
    Q_INVOKABLE void selectIndex(int index);
    Q_INVOKABLE bool loadSelected();
    Q_INVOKABLE bool loadPluginAt(int index);
    Q_INVOKABLE int findPlugin(const QString &text) const;
    Q_INVOKABLE void unload();
    Q_INVOKABLE void setParam(quint32 id, double value);
    Q_INVOKABLE void setProgram(int index);
    Q_INVOKABLE bool saveState();
    Q_INVOKABLE bool loadState();
    Q_INVOKABLE bool saveStateTo(const QString &path);
    Q_INVOKABLE bool loadStateFrom(const QString &path);
    Q_INVOKABLE void refreshParams();
    Q_INVOKABLE void refreshPrograms();
    Q_INVOKABLE QVariantMap param(int row) const;
    Q_INVOKABLE QVariantMap plugin(int row) const;

    Q_INVOKABLE void attachEditor(QObject *windowObject, QQuickItem *placeholder);
    Q_INVOKABLE bool openEditor();
    Q_INVOKABLE void closeEditor();
    Q_INVOKABLE void setEditorCovered(bool covered);
    Q_INVOKABLE void refreshEditorGeometry();
    Q_INVOKABLE bool captureEditor(const QString &file);
    Q_INVOKABLE bool captureWindow(const QString &file);

    // After the event loop: editor_close -> plugin_destroy -> host destroy.
    void shutdown();

    // Internal: called on the GUI thread by the worker-thread scan task through
    // a queued invocation. Not part of the QML surface.
    void onScanFinished(int code, const QString &json, const QString &error);

signals:
    void stateChanged();
    void scanChanged();
    void pluginsChanged();
    void selectionChanged();
    void pluginChanged();
    void paramsChanged();
    void programsChanged();
    void editorChanged();

private:
    void loadLibrary();
    void resolveSearchPaths();
    void startScan(const QStringList &paths);
    bool loadInternal(const QString &path, const QString &cid, const QString &state);
    void destroyPlugin();
    void refreshParams(bool full);
    void setLastError(const QString &message);
    QString takeString(char *value) const;
    QString threadError() const;
    bool checkCode(qint32 code, const QString &what);
    void updateEditorState();

    QLibrary *m_library = nullptr;
    FerrousVst3Plugin *m_plugin = nullptr;
    Vst3EditorHost m_editor;
    Vst3PluginModel m_plugins;
    Vst3ParamModel m_params;

    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_detail;
    QString m_lastError;
    QString m_scanStatus = QStringLiteral("not scanned");
    QString m_searchPathText;
    QString m_statePath;
    QString m_stateStatus;
    QString m_pluginName;
    QString m_pluginVendor;
    QString m_pluginCategory;
    QString m_pluginPath;
    QString m_pluginCid;
    QString m_editorError;

    QStringList m_searchPaths;
    QVariantList m_programs;
    QString m_programListName;
    int m_currentProgram = -1;
    bool m_hasPrograms = false;
    int m_selectedIndex = -1;
    bool m_scanning = false;
    bool m_hasEditor = false;
    bool m_abiOk = false;
    bool m_shuttingDown = false;

    QTimer m_paramTimer;

    // Resolved entry points (all optional until the ABI check passes).
    quint32 (*m_abiVersion)() = nullptr;
    const char *(*m_versionString)() = nullptr;
    void (*m_stringFree)(char *) = nullptr;
    char *(*m_lastErrorFn)() = nullptr;
    FerrousVst3Code (*m_defaultPaths)(char **) = nullptr;
    FerrousVst3Code (*m_scan)(const char *, char **) = nullptr;
    FerrousVst3Code (*m_pluginLoad)(const char *, const char *, double, quint32, const char *,
                                    FerrousVst3Plugin **) = nullptr;
    void (*m_pluginDestroy)(FerrousVst3Plugin *) = nullptr;
    FerrousVst3Code (*m_getName)(FerrousVst3Plugin *, char **) = nullptr;
    FerrousVst3Code (*m_saveState)(FerrousVst3Plugin *, char **) = nullptr;
    FerrousVst3Code (*m_paramsJson)(FerrousVst3Plugin *, char **) = nullptr;
    FerrousVst3Code (*m_setParam)(FerrousVst3Plugin *, quint32, double) = nullptr;
    FerrousVst3Code (*m_getParam)(FerrousVst3Plugin *, quint32, double *, char **) = nullptr;
    FerrousVst3Code (*m_programsJson)(FerrousVst3Plugin *, char **) = nullptr;
    FerrousVst3Code (*m_setProgram)(FerrousVst3Plugin *, qint32) = nullptr;
    qint32 (*m_hasEditorFn)(FerrousVst3Plugin *) = nullptr;

    Vst3EditorApi m_editorApi;
};
