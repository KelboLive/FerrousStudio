#include "vst3bridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QPointer>
#include <QRunnable>
#include <QSaveFile>
#include <QStandardPaths>
#include <QThreadPool>

#include <algorithm>

namespace {

constexpr int kParamPollMs = 300;
constexpr int kMaxErrorMessage = 800;

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

QString defaultStatePath()
{
    return QDir(QStandardPaths::writableLocation(QStandardPaths::AppDataLocation))
        .filePath(QStringLiteral("vst3-state.json"));
}

class Vst3ScanTask final : public QRunnable
{
public:
    using ScanFn = FerrousVst3Code (*)(const char *, char **);
    using FreeFn = void (*)(char *);
    using LastErrorFn = char *(*)();

    Vst3ScanTask(Vst3Bridge *bridge, QByteArray paths, ScanFn scan, FreeFn stringFree,
                 LastErrorFn lastError)
        : m_bridge(bridge)
        , m_paths(std::move(paths))
        , m_scan(scan)
        , m_stringFree(stringFree)
        , m_lastError(lastError)
    {
        setAutoDelete(true);
    }

    void run() override
    {
        char *out = nullptr;
        const int code =
            m_scan(m_paths.isEmpty() ? nullptr : m_paths.constData(), &out);
        QString json;
        if (out) {
            json = QString::fromUtf8(out);
            m_stringFree(out);
        }
        QString error;
        if (code != 0 && m_lastError) {
            char *message = m_lastError();
            if (message) {
                error = QString::fromUtf8(message);
                m_stringFree(message);
            }
        }
        Vst3Bridge *bridge = m_bridge;
        QPointer<Vst3Bridge> guard(bridge);
        // Post through QCoreApplication, which outlives the bridge, so a scan
        // that finishes during shutdown can never call into a destroyed object.
        QCoreApplication *app = QCoreApplication::instance();
        if (app) {
            QMetaObject::invokeMethod(
                app,
                [guard, code, json, error]() {
                    if (guard)
                        guard->onScanFinished(code, json, error);
                },
                Qt::QueuedConnection);
        }
    }

private:
    Vst3Bridge *m_bridge = nullptr;
    QByteArray m_paths;
    ScanFn m_scan = nullptr;
    FreeFn m_stringFree = nullptr;
    LastErrorFn m_lastError = nullptr;
};

} // namespace

Vst3Bridge::Vst3Bridge(QObject *parent)
    : QObject(parent)
{
    m_paramTimer.setInterval(kParamPollMs);
    connect(&m_paramTimer, &QTimer::timeout, this, [this]() { refreshParams(false); });
    connect(&m_editor, &Vst3EditorHost::stateChanged, this,
            &Vst3Bridge::updateEditorState, Qt::UniqueConnection);

    loadLibrary();
    resolveSearchPaths();
}

Vst3Bridge::~Vst3Bridge()
{
    shutdown();
}

bool Vst3Bridge::available() const
{
    return m_abiOk && m_scan && m_pluginLoad && m_pluginDestroy && m_getName
        && m_paramsJson && m_setParam && m_programsJson;
}

void Vst3Bridge::setStatePath(const QString &path)
{
    m_statePath = path;
    emit stateChanged();
}

void Vst3Bridge::setShotsDir(const QString &dir)
{
    m_editor.setShotsDir(dir);
}

void Vst3Bridge::setSearchPaths(const QStringList &paths)
{
    m_searchPaths.clear();
    for (const QString &path : paths) {
        const QString clean = QDir::cleanPath(path.trimmed());
        if (!clean.isEmpty() && !m_searchPaths.contains(clean))
            m_searchPaths.append(clean);
    }
    m_searchPathText = m_searchPaths.isEmpty()
        ? QStringLiteral("default VST3 folders")
        : m_searchPaths.join(QStringLiteral("; "));
    emit stateChanged();
}

void Vst3Bridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;
    const QByteArray envPath = qgetenv("FERROUS_VST3_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_vst3_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_vst3_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_vst3_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_vst3_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_vst3_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[vst3] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (!m_library) {
        m_detail = QStringLiteral("ferrous_vst3_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-vst3-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[vst3] library not found; VST3 dock disabled";
        return;
    }

    m_abiVersion = resolveAs<quint32 (*)()>(m_library, "ferrous_vst3_abi_version");
    m_versionString =
        resolveAs<const char *(*)()>(m_library, "ferrous_vst3_version_string");
    m_stringFree = resolveAs<void (*)(char *)>(m_library, "ferrous_vst3_string_free");
    m_lastErrorFn = resolveAs<char *(*)()>(m_library, "ferrous_vst3_last_error");
    m_defaultPaths =
        resolveAs<FerrousVst3Code (*)(char **)>(m_library,
                                                "ferrous_vst3_default_search_paths_json");
    m_scan = resolveAs<FerrousVst3Code (*)(const char *, char **)>(
        m_library, "ferrous_vst3_scan_json");
    m_pluginLoad = resolveAs<FerrousVst3Code (*)(const char *, const char *, double, quint32,
                                                 const char *, FerrousVst3Plugin **)>(
        m_library, "ferrous_vst3_plugin_load");
    m_pluginDestroy =
        resolveAs<void (*)(FerrousVst3Plugin *)>(m_library, "ferrous_vst3_plugin_destroy");
    m_getName = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, char **)>(
        m_library, "ferrous_vst3_plugin_name");
    m_saveState = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, char **)>(
        m_library, "ferrous_vst3_plugin_save_state");
    m_paramsJson = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, char **)>(
        m_library, "ferrous_vst3_plugin_params_json");
    m_setParam = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, quint32, double)>(
        m_library, "ferrous_vst3_plugin_set_param");
    m_getParam = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, quint32, double *, char **)>(
        m_library, "ferrous_vst3_plugin_get_param");
    m_programsJson = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, char **)>(
        m_library, "ferrous_vst3_plugin_programs_json");
    m_setProgram = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, qint32)>(
        m_library, "ferrous_vst3_plugin_set_program");
    m_hasEditorFn = resolveAs<qint32 (*)(FerrousVst3Plugin *)>(
        m_library, "ferrous_vst3_plugin_has_editor");

    m_editorApi.open = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, void *, double,
                                                     FerrousVst3ResizeFn, void *,
                                                     FerrousVst3Size *)>(
        m_library, "ferrous_vst3_editor_open");
    m_editorApi.close =
        resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *)>(m_library,
                                                            "ferrous_vst3_editor_close");
    m_editorApi.getSize = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *,
                                                        FerrousVst3Size *)>(
        m_library, "ferrous_vst3_editor_get_size");
    m_editorApi.canResize =
        resolveAs<int32_t (*)(FerrousVst3Plugin *)>(m_library,
                                                    "ferrous_vst3_editor_can_resize");
    m_editorApi.setSize = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, int32_t, int32_t,
                                                        FerrousVst3Size *)>(
        m_library, "ferrous_vst3_editor_set_size");
    m_editorApi.setDpiScale = resolveAs<FerrousVst3Code (*)(FerrousVst3Plugin *, double)>(
        m_library, "ferrous_vst3_editor_set_dpi_scale");
    m_editorApi.isOpen =
        resolveAs<int32_t (*)(FerrousVst3Plugin *)>(m_library, "ferrous_vst3_editor_is_open");
    m_editor.setApi(m_editorApi);

    if (!m_abiVersion || !m_stringFree || !m_lastErrorFn) {
        m_detail = QStringLiteral("VST3 DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[vst3]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersion();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_VST3_ABI_VERSION) {
        m_detail = QStringLiteral("VST3 ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_VST3_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[vst3]" << m_detail;
        return;
    }

    QStringList missing;
    if (!m_scan)
        missing << QStringLiteral("scan_json");
    if (!m_pluginLoad)
        missing << QStringLiteral("plugin_load");
    if (!m_pluginDestroy)
        missing << QStringLiteral("plugin_destroy");
    if (!m_getName)
        missing << QStringLiteral("plugin_name");
    if (!m_saveState)
        missing << QStringLiteral("plugin_save_state");
    if (!m_paramsJson)
        missing << QStringLiteral("plugin_params_json");
    if (!m_setParam)
        missing << QStringLiteral("plugin_set_param");
    if (!m_getParam)
        missing << QStringLiteral("plugin_get_param");
    if (!m_programsJson)
        missing << QStringLiteral("plugin_programs_json");
    if (!m_setProgram)
        missing << QStringLiteral("plugin_set_program");
    if (!m_hasEditorFn)
        missing << QStringLiteral("plugin_has_editor");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("VST3 DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[vst3]" << m_detail;
        return;
    }

    m_abiOk = true;
    if (!m_editorApi.complete())
        qWarning() << "[vst3] editor entry points missing; editor disabled";
    if (m_statePath.isEmpty())
        m_statePath = defaultStatePath();

    const QString version =
        m_versionString ? QString::fromUtf8(m_versionString()) : QStringLiteral("unknown");
    qInfo().noquote() << "[vst3] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << version;
}

void Vst3Bridge::resolveSearchPaths()
{
    QStringList paths;
    if (m_defaultPaths && m_stringFree) {
        char *out = nullptr;
        if (m_defaultPaths(&out) == FERROUS_VST3_OK && out) {
            const QJsonDocument document = QJsonDocument::fromJson(QByteArray(out));
            if (document.isArray()) {
                for (const QJsonValue &value : document.array()) {
                    const QString path = value.toString();
                    if (!path.isEmpty())
                        paths << QDir::cleanPath(path);
                }
            }
            m_stringFree(out);
        }
    }

    const QByteArray extra = qgetenv("FERROUS_VST3_PATHS");
    if (!extra.isEmpty()) {
        const QStringList parts =
            QString::fromLocal8Bit(extra).split(QLatin1Char(';'), Qt::SkipEmptyParts);
        for (const QString &part : parts) {
            const QString clean = QDir::cleanPath(part.trimmed());
            if (!clean.isEmpty())
                paths << clean;
        }
    }

    // The build stages the test bundle and any development plugins here. A
    // packaged install simply has no such folder.
    const QString staged =
        QDir(QCoreApplication::applicationDirPath()).filePath(QStringLiteral("vst3-plugins"));
    if (QFileInfo(staged).isDir())
        paths << QDir::cleanPath(staged);

    paths.removeDuplicates();
    m_searchPaths = paths;
    m_searchPathText = paths.isEmpty()
        ? QStringLiteral("default VST3 folders")
        : paths.join(QStringLiteral("; "));
    qInfo().noquote() << "[vst3] search paths:" << m_searchPathText;
}

void Vst3Bridge::rescan()
{
    startScan(m_searchPaths);
}

void Vst3Bridge::scanPaths(const QStringList &paths)
{
    QStringList cleaned;
    for (const QString &path : paths) {
        const QString clean = QDir::cleanPath(path.trimmed());
        if (!clean.isEmpty())
            cleaned << clean;
    }
    startScan(cleaned);
}

void Vst3Bridge::startScan(const QStringList &paths)
{
    if (m_scanning)
        return;
    if (!available()) {
        m_scanStatus = QStringLiteral("VST3 FFI unavailable");
        emit scanChanged();
        return;
    }

    QByteArray pathsJson;
    if (!paths.isEmpty()) {
        QJsonArray array;
        for (const QString &path : paths)
            array.append(path);
        pathsJson = QJsonDocument(array).toJson(QJsonDocument::Compact);
    }

    m_scanning = true;
    m_scanStatus = QStringLiteral("scanning %1 folder(s)…")
                       .arg(static_cast<int>(paths.isEmpty() ? 3 : paths.size()));
    qInfo().noquote() << "[vst3] scan started (worker thread) on"
                      << (paths.isEmpty() ? QStringLiteral("default folders")
                                          : paths.join(QStringLiteral("; ")));
    emit scanChanged();

    auto *task = new Vst3ScanTask(this, pathsJson, m_scan, m_stringFree, m_lastErrorFn);
    QThreadPool::globalInstance()->start(task);
}

void Vst3Bridge::onScanFinished(int code, const QString &json, const QString &error)
{
    m_scanning = false;
    if (code != 0) {
        m_scanStatus = QStringLiteral("scan failed (%1): %2")
                           .arg(code)
                           .arg(error.isEmpty() ? QStringLiteral("no message") : error);
        setLastError(m_scanStatus);
        qWarning().noquote() << "[vst3]" << m_scanStatus;
        emit scanChanged();
        return;
    }

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8(), &parseError);
    if (!document.isObject()) {
        m_scanStatus = QStringLiteral("scan returned malformed JSON: %1")
                           .arg(parseError.errorString());
        qWarning().noquote() << "[vst3]" << m_scanStatus;
        emit scanChanged();
        return;
    }

    const QJsonObject root = document.object();
    const QJsonArray plugins = root.value(QStringLiteral("plugins")).toArray();
    const QJsonArray errors = root.value(QStringLiteral("errors")).toArray();
    m_plugins.setPlugins(plugins);
    m_selectedIndex = m_plugins.count() > 0 ? 0 : -1;

    for (const QJsonValue &value : errors) {
        const QJsonObject object = value.toObject();
        qWarning().noquote() << "[vst3] bundle failed:"
                             << object.value(QStringLiteral("path")).toString() << "-"
                             << object.value(QStringLiteral("message")).toString();
    }

    m_scanStatus = QStringLiteral("%1 plugin(s) · %2 error(s)%3")
                       .arg(m_plugins.count())
                       .arg(static_cast<int>(errors.size()))
                       .arg(m_plugins.droppedCount() > 0
                                ? QStringLiteral(" · %1 capped").arg(m_plugins.droppedCount())
                                : QString());
    qInfo().noquote() << "[vst3] scan finished:" << m_scanStatus;
    m_lastError.clear();
    emit pluginsChanged();
    emit selectionChanged();
    emit scanChanged();
    emit stateChanged();
}

QString Vst3Bridge::selectedLabel() const
{
    const QVariantMap plugin = m_plugins.plugin(m_selectedIndex);
    return plugin.isEmpty() ? QStringLiteral("no plugin selected")
                            : plugin.value(QStringLiteral("label")).toString();
}

void Vst3Bridge::selectIndex(int index)
{
    if (index < -1 || index >= m_plugins.count())
        return;
    if (m_selectedIndex == index)
        return;
    m_selectedIndex = index;
    emit selectionChanged();
}

int Vst3Bridge::findPlugin(const QString &text) const
{
    return m_plugins.findContains(text);
}

bool Vst3Bridge::loadSelected()
{
    return loadPluginAt(m_selectedIndex);
}

bool Vst3Bridge::loadPluginAt(int index)
{
    if (m_scanning) {
        setLastError(QStringLiteral("wait for the scan to finish before loading"));
        return false;
    }
    if (!available()) {
        setLastError(m_detail.isEmpty() ? QStringLiteral("VST3 FFI unavailable") : m_detail);
        return false;
    }
    if (index < 0 || index >= m_plugins.count()) {
        setLastError(QStringLiteral("no plugin selected"));
        return false;
    }
    m_selectedIndex = index;
    emit selectionChanged();
    const QVariantMap plugin = m_plugins.plugin(index);
    return loadInternal(plugin.value(QStringLiteral("path")).toString(),
                        plugin.value(QStringLiteral("cid")).toString(), QString());
}

bool Vst3Bridge::loadInternal(const QString &path, const QString &cid, const QString &state)
{
    if (m_shuttingDown || path.isEmpty() || cid.isEmpty())
        return false;

    // The editor must be closed before the old handle is destroyed.
    closeEditor();
    destroyPlugin();
    m_editorError.clear();

    const QByteArray pathUtf8 = path.toUtf8();
    const QByteArray cidUtf8 = cid.toUtf8();
    const QByteArray stateUtf8 = state.toUtf8();
    FerrousVst3Plugin *plugin = nullptr;
    const FerrousVst3Code rc = m_pluginLoad(
        pathUtf8.constData(), cidUtf8.constData(), 48000.0, 480,
        state.isEmpty() ? nullptr : stateUtf8.constData(), &plugin);
    if (rc != FERROUS_VST3_OK || !plugin) {
        setLastError(QStringLiteral("plugin_load failed (%1): %2")
                         .arg(rc)
                         .arg(threadError()));
        m_stateStatus = QStringLiteral("load failed");
        qWarning().noquote() << "[vst3] plugin_load failed" << rc << threadError();
        emit pluginChanged();
        emit stateChanged();
        return false;
    }

    m_plugin = plugin;
    m_pluginPath = path;
    m_pluginCid = cid;

    char *name = nullptr;
    if (m_getName(plugin, &name) == FERROUS_VST3_OK)
        m_pluginName = takeString(name);
    else
        m_pluginName = QFileInfo(path).completeBaseName();
    if (m_pluginName.isEmpty())
        m_pluginName = QStringLiteral("<unnamed plugin>");

    // Vendor/category come from the scan row (the ABI exposes the name only).
    for (int row = 0; row < m_plugins.count(); ++row) {
        const QVariantMap entry = m_plugins.plugin(row);
        if (entry.value(QStringLiteral("cid")).toString() == cid
            && entry.value(QStringLiteral("path")).toString() == path) {
            m_pluginVendor = entry.value(QStringLiteral("vendor")).toString();
            m_pluginCategory = entry.value(QStringLiteral("category")).toString();
            break;
        }
    }

    m_hasEditor = m_hasEditorFn && m_hasEditorFn(plugin) != 0;
    m_lastError.clear();
    refreshParams(true);
    refreshPrograms();
    m_paramTimer.start();
    m_stateStatus = state.isEmpty() ? QStringLiteral("loaded") : QStringLiteral("state restored");

    qInfo().noquote() << QStringLiteral("[vst3] loaded %1 (%2) | params %3 | programs %4 | "
                                       "editor %5 | state %6")
                             .arg(m_pluginName, m_pluginVendor)
                             .arg(m_params.count())
                             .arg(static_cast<int>(m_programs.size()))
                             .arg(m_hasEditor ? "reported" : "none")
                             .arg(state.isEmpty() ? "fresh" : "restored");
    emit pluginChanged();
    emit stateChanged();
    return true;
}

void Vst3Bridge::destroyPlugin()
{
    closeEditor();
    if (m_plugin) {
        if (m_pluginDestroy)
            m_pluginDestroy(m_plugin);
        m_plugin = nullptr;
        qInfo() << "[vst3] plugin_destroy";
    }
    m_paramTimer.stop();
    const bool hadParams = m_params.count() > 0;
    m_params.clear();
    const bool hadPrograms = !m_programs.isEmpty();
    m_programs.clear();
    m_programListName.clear();
    m_hasPrograms = false;
    m_currentProgram = -1;
    m_hasEditor = false;
    m_editorError.clear();
    m_pluginName.clear();
    m_pluginVendor.clear();
    m_pluginCategory.clear();
    m_pluginPath.clear();
    m_pluginCid.clear();
    if (hadParams)
        emit paramsChanged();
    if (hadPrograms)
        emit programsChanged();
    emit pluginChanged();
}

void Vst3Bridge::unload()
{
    destroyPlugin();
    m_stateStatus = QStringLiteral("unloaded");
    emit stateChanged();
}

void Vst3Bridge::refreshParams()
{
    refreshParams(false);
}

QVariantMap Vst3Bridge::param(int row) const
{
    return m_params.param(row);
}

QVariantMap Vst3Bridge::plugin(int row) const
{
    return m_plugins.plugin(row);
}

void Vst3Bridge::refreshParams(bool full)
{
    if (!m_plugin || !m_paramsJson)
        return;
    char *out = nullptr;
    const FerrousVst3Code rc = m_paramsJson(m_plugin, &out);
    if (rc != FERROUS_VST3_OK) {
        if (out)
            takeString(out);
        setLastError(QStringLiteral("params_json failed (%1): %2").arg(rc).arg(threadError()));
        return;
    }
    const QString json = takeString(out);
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isArray()) {
        setLastError(QStringLiteral("params_json returned malformed JSON"));
        return;
    }
    if (full) {
        m_params.setParams(document.array());
        emit paramsChanged();
    } else if (m_params.updateValues(document.array())) {
        emit paramsChanged();
    }
}

void Vst3Bridge::refreshPrograms()
{
    if (!m_plugin || !m_programsJson) {
        return;
    }
    char *out = nullptr;
    const FerrousVst3Code rc = m_programsJson(m_plugin, &out);
    if (rc != FERROUS_VST3_OK) {
        if (out)
            takeString(out);
        setLastError(QStringLiteral("programs_json failed (%1): %2").arg(rc).arg(threadError()));
        return;
    }
    const QString json = takeString(out);
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        setLastError(QStringLiteral("programs_json returned malformed JSON"));
        return;
    }
    const QJsonObject root = document.object();
    const QJsonArray programs = root.value(QStringLiteral("programs")).toArray();
    QVariantList list;
    list.reserve(programs.size());
    for (const QJsonValue &value : programs)
        list.append(value.toString());
    m_programs = list;
    m_hasPrograms = root.value(QStringLiteral("param_id")).isDouble() && !programs.isEmpty();
    m_programListName = root.value(QStringLiteral("list_name")).toString();
    m_currentProgram = root.value(QStringLiteral("current")).toInt(-1);
    emit programsChanged();
}

void Vst3Bridge::setParam(quint32 id, double value)
{
    if (!m_plugin || !m_setParam) {
        setLastError(QStringLiteral("set_param ignored: no plugin loaded"));
        return;
    }
    const double clamped = std::clamp(value, 0.0, 1.0);
    const FerrousVst3Code rc = m_setParam(m_plugin, id, clamped);
    if (rc != FERROUS_VST3_OK) {
        setLastError(QStringLiteral("set_param %1 failed (%2): %3")
                         .arg(id)
                         .arg(rc)
                         .arg(threadError()));
        return;
    }

    double actual = clamped;
    QString display;
    if (m_getParam) {
        char *text = nullptr;
        if (m_getParam(m_plugin, id, &actual, &text) == FERROUS_VST3_OK) {
            display = takeString(text);
        } else if (text) {
            takeString(text);
        }
    }
    m_params.setValue(id, actual, display);
}

void Vst3Bridge::setProgram(int index)
{
    if (!m_plugin || !m_setProgram) {
        setLastError(QStringLiteral("set_program ignored: no plugin loaded"));
        return;
    }
    if (index < 0 || index >= m_programs.size()) {
        setLastError(QStringLiteral("program %1 is out of range").arg(index));
        return;
    }
    const FerrousVst3Code rc = m_setProgram(m_plugin, index);
    if (rc != FERROUS_VST3_OK) {
        setLastError(QStringLiteral("set_program %1 failed (%2): %3")
                         .arg(index)
                         .arg(rc)
                         .arg(threadError()));
        return;
    }
    m_stateStatus = QStringLiteral("program: %1").arg(m_programs.at(index).toString());
    refreshPrograms();
    refreshParams(true);
    emit stateChanged();
}

bool Vst3Bridge::saveState()
{
    return saveStateTo(m_statePath);
}

bool Vst3Bridge::saveStateTo(const QString &path)
{
    if (!m_plugin || !m_saveState) {
        setLastError(QStringLiteral("save state: no plugin loaded"));
        return false;
    }
    QString target = path;
    if (target.isEmpty())
        target = m_statePath.isEmpty() ? defaultStatePath() : m_statePath;

    char *out = nullptr;
    const FerrousVst3Code rc = m_saveState(m_plugin, &out);
    if (rc != FERROUS_VST3_OK) {
        if (out)
            takeString(out);
        setLastError(QStringLiteral("save_state failed (%1): %2").arg(rc).arg(threadError()));
        return false;
    }
    const QString state = takeString(out);

    QJsonObject pluginDocument;
    pluginDocument.insert(QStringLiteral("name"), m_pluginName);
    pluginDocument.insert(QStringLiteral("vendor"), m_pluginVendor);
    pluginDocument.insert(QStringLiteral("path"), shortPath(m_pluginPath));
    pluginDocument.insert(QStringLiteral("cid"), m_pluginCid);

    QJsonObject document;
    document.insert(QStringLiteral("schema"), QStringLiteral("ferrous.vst3-state"));
    document.insert(QStringLiteral("schemaVersion"), 1);
    document.insert(QStringLiteral("plugin"), pluginDocument);
    document.insert(QStringLiteral("state"), state);

    QDir().mkpath(QFileInfo(target).absolutePath());
    QSaveFile file(target);
    if (!file.open(QIODevice::WriteOnly)) {
        setLastError(QStringLiteral("save state: %1").arg(file.errorString()));
        return false;
    }
    file.write(QJsonDocument(document).toJson(QJsonDocument::Compact));
    if (!file.commit()) {
        setLastError(QStringLiteral("save state: %1").arg(file.errorString()));
        return false;
    }

    m_stateStatus = QStringLiteral("saved %1 chars to %2")
                        .arg(static_cast<int>(state.size()))
                        .arg(QFileInfo(target).fileName());
    qInfo().noquote() << "[vst3] state saved (" << state.size() << "chars ) ->"
                      << shortPath(target);
    emit stateChanged();
    return true;
}

bool Vst3Bridge::loadState()
{
    return loadStateFrom(m_statePath);
}

bool Vst3Bridge::loadStateFrom(const QString &path)
{
    QString source = path;
    if (source.isEmpty())
        source = m_statePath.isEmpty() ? defaultStatePath() : m_statePath;
    QFile file(source);
    if (!file.open(QIODevice::ReadOnly)) {
        setLastError(QStringLiteral("load state: %1").arg(file.errorString()));
        return false;
    }
    const QJsonDocument parsed = QJsonDocument::fromJson(file.readAll());
    if (!parsed.isObject()) {
        setLastError(QStringLiteral("load state: malformed JSON in %1").arg(source));
        return false;
    }
    const QJsonObject document = parsed.object();
    if (document.value(QStringLiteral("schema")).toString()
            != QStringLiteral("ferrous.vst3-state")
        || document.value(QStringLiteral("schemaVersion")).toInt(-1) != 1) {
        setLastError(QStringLiteral("load state: not a ferrous.vst3-state v1 document"));
        return false;
    }
    const QJsonObject plugin = document.value(QStringLiteral("plugin")).toObject();
    const QString state = document.value(QStringLiteral("state")).toString();
    const QString savedPath = plugin.value(QStringLiteral("path")).toString();
    const QString savedCid = plugin.value(QStringLiteral("cid")).toString();

    const QString restorePath = m_plugin ? m_pluginPath : savedPath;
    const QString restoreCid = m_plugin ? m_pluginCid : savedCid;
    if (restorePath.isEmpty() || restoreCid.isEmpty()) {
        setLastError(QStringLiteral("load state: the document has no plugin path/cid"));
        return false;
    }
    if (!loadInternal(restorePath, restoreCid, state)) {
        m_stateStatus = QStringLiteral("state restore failed");
        emit stateChanged();
        return false;
    }
    m_stateStatus = QStringLiteral("restored %1 chars from %2")
                        .arg(static_cast<int>(state.size()))
                        .arg(QFileInfo(source).fileName());
    if (m_pluginVendor.isEmpty()) {
        const QString vendor = plugin.value(QStringLiteral("vendor")).toString();
        if (!vendor.isEmpty()) {
            m_pluginVendor = vendor;
            emit pluginChanged();
        }
    }
    qInfo().noquote() << "[vst3] state restored from" << shortPath(source);
    emit stateChanged();
    return true;
}

void Vst3Bridge::attachEditor(QObject *windowObject, QQuickItem *placeholder)
{
    m_editor.attach(windowObject, placeholder);
    emit editorChanged();
}

bool Vst3Bridge::openEditor()
{
    if (!m_plugin) {
        m_stateStatus = QStringLiteral("load a plugin before opening its editor");
        emit stateChanged();
        return false;
    }
    if (!m_hasEditor) {
        m_editorError = QStringLiteral("the plugin reports no editor");
        emit pluginChanged();
        return false;
    }
    int code = 0;
    QString error;
    if (!m_editor.openFor(m_plugin, &code, &error)) {
        const QString detail = threadError();
        m_editorError = error;
        if (!detail.isEmpty())
            m_editorError += QStringLiteral(": ") + detail;
        m_stateStatus = QStringLiteral("editor unavailable");
        qWarning().noquote() << "[vst3] editor unavailable:" << m_editorError;
        emit pluginChanged();
        emit stateChanged();
        return false;
    }
    m_editorError.clear();
    m_editor.refreshGeometry();
    m_stateStatus = QStringLiteral("editor open");
    refreshParams(true);
    emit pluginChanged();
    emit editorChanged();
    emit stateChanged();
    return true;
}

void Vst3Bridge::closeEditor()
{
    const bool wasOpen = m_editor.isOpen();
    m_editor.closeEditor();
    if (wasOpen && m_plugin)
        m_stateStatus = QStringLiteral("editor closed");
    emit editorChanged();
    if (wasOpen)
        emit stateChanged();
}

void Vst3Bridge::setEditorCovered(bool covered)
{
    m_editor.setCovered(covered);
    emit editorChanged();
}

void Vst3Bridge::refreshEditorGeometry()
{
    m_editor.refreshGeometry();
    emit editorChanged();
}

bool Vst3Bridge::captureEditor(const QString &file)
{
    return m_editor.captureHost(file);
}

bool Vst3Bridge::captureWindow(const QString &file)
{
    return m_editor.captureWindow(file);
}

void Vst3Bridge::updateEditorState()
{
    emit editorChanged();
}

void Vst3Bridge::setLastError(const QString &message)
{
    QString trimmed = message.trimmed();
    if (trimmed.size() > kMaxErrorMessage)
        trimmed = trimmed.left(kMaxErrorMessage) + QStringLiteral("…");
    m_lastError = trimmed;
    if (!trimmed.isEmpty())
        qWarning().noquote() << "[vst3]" << trimmed;
    emit stateChanged();
}

QString Vst3Bridge::takeString(char *value) const
{
    if (!value)
        return {};
    const QString text = QString::fromUtf8(value);
    if (m_stringFree)
        m_stringFree(value);
    return text;
}

QString Vst3Bridge::threadError() const
{
    if (!m_lastErrorFn || !m_stringFree)
        return {};
    char *message = m_lastErrorFn();
    return takeString(message);
}

bool Vst3Bridge::checkCode(qint32 code, const QString &what)
{
    if (code == FERROUS_VST3_OK)
        return true;
    const QString detail = threadError();
    setLastError(detail.isEmpty() ? QStringLiteral("%1 failed (%2)").arg(what).arg(code)
                                  : QStringLiteral("%1 failed (%2): %3")
                                        .arg(what)
                                        .arg(code)
                                        .arg(detail));
    return false;
}

void Vst3Bridge::shutdown()
{
    if (m_shuttingDown)
        return;
    m_shuttingDown = true;
    m_paramTimer.stop();
    // editor_close first (never destroy a plugin while its editor is open).
    m_editor.shutdown();
    destroyPlugin();
    m_plugin = nullptr;
    qInfo() << "[vst3] shutdown complete";
}
