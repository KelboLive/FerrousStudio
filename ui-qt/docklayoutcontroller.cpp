#include "docklayoutcontroller.h"

#include <kddockwidgets/Config.h>
#include <kddockwidgets/KDDockWidgets.h>
#include <kddockwidgets/LayoutSaver.h>
#include <kddockwidgets/kddockwidgets_version.h>
#include <kddockwidgets/core/DockRegistry.h>
#include <kddockwidgets/core/DockWidget.h>
#include <kddockwidgets/core/Group.h>
#include <kddockwidgets/core/MainWindow.h>

#include <QCoreApplication>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <QPixmap>
#include <QQmlApplicationEngine>
#include <QQuickWindow>
#include <QSaveFile>
#include <QScreen>
#include <QSet>
#include <QStandardPaths>
#include <QWindow>

#include <algorithm>

namespace {

constexpr const char *kSchema = "ferrous.dock-layout";
// v11: the Ferrous Link panel (`link`) joins the workspace as a closed tab in
// the Stats group; the manifest is now seventeen ids. A v10 (or older) file
// cannot name the new dock, so it is refused before LayoutSaver sees it and the
// default layout wins.
constexpr int kSchemaVersion = 11;
constexpr const char *kMainWindowName = "FerrousMain";

QString kddwVersion()
{
    return QStringLiteral(KDDOCKWIDGETS_VERSION_STRING);
}

QString dockTitle(const QString &name)
{
    if (name == QStringLiteral("scenes"))
        return QStringLiteral("Scenes");
    if (name == QStringLiteral("sources"))
        return QStringLiteral("Sources");
    if (name == QStringLiteral("preview"))
        return QStringLiteral("Preview");
    if (name == QStringLiteral("controls"))
        return QStringLiteral("Controls");
    if (name == QStringLiteral("properties"))
        return QStringLiteral("Properties");
    if (name == QStringLiteral("mixer"))
        return QStringLiteral("Mixer");
    if (name == QStringLiteral("stats"))
        return QStringLiteral("Stats");
    if (name == QStringLiteral("performance"))
        return QStringLiteral("Performance");
    if (name == QStringLiteral("link"))
        return QStringLiteral("Ferrous Link");
    if (name == QStringLiteral("browser"))
        return QStringLiteral("Browser");
    if (name == QStringLiteral("soundboard"))
        return QStringLiteral("Soundboard");
    if (name == QStringLiteral("tiktok"))
        return QStringLiteral("TikTok LIVE");
    if (name == QStringLiteral("tiktok-chat"))
        return QStringLiteral("TikTok LIVE Chat");
    if (name == QStringLiteral("vst3"))
        return QStringLiteral("VST3");
    if (name == QStringLiteral("filters"))
        return QStringLiteral("Filters");
    if (name == QStringLiteral("multiview"))
        return QStringLiteral("Multiview");
    if (name == QStringLiteral("vertical"))
        return QStringLiteral("Vertical");
    return name;
}

} // namespace

DockLayoutController::DockLayoutController(QObject *parent)
    : QObject(parent)
{
}

bool DockLayoutController::available() const
{
    return QFileInfo::exists(m_storagePath);
}

void DockLayoutController::setStoragePath(const QString &path)
{
    if (m_storagePath == path)
        return;
    m_storagePath = path;
    emit storagePathChanged();
    emit availableChanged();
}

QStringList DockLayoutController::panelNames()
{
    return { QStringLiteral("scenes"), QStringLiteral("sources"),
             QStringLiteral("preview"), QStringLiteral("controls"),
             QStringLiteral("properties"), QStringLiteral("mixer"),
             QStringLiteral("stats"), QStringLiteral("performance"),
             QStringLiteral("link"), QStringLiteral("browser"),
             QStringLiteral("soundboard"), QStringLiteral("tiktok"),
             QStringLiteral("tiktok-chat"), QStringLiteral("vst3"),
             QStringLiteral("filters"), QStringLiteral("multiview"),
             QStringLiteral("vertical") };
}

QString DockLayoutController::panelTitle(const QString &name)
{
    return dockTitle(name);
}

void DockLayoutController::setStatus(const QString &status, const QString &error)
{
    if (m_statusText == status && m_lastError == error)
        return;
    m_statusText = status;
    m_lastError = error;
    emit statusTextChanged();
}

QQuickWindow *DockLayoutController::rootWindow() const
{
    if (!m_engine || m_engine->rootObjects().isEmpty())
        return nullptr;
    return qobject_cast<QQuickWindow *>(m_engine->rootObjects().constFirst());
}

QJsonObject DockLayoutController::buildEnvelope() const
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    const QStringList names = panelNames();

    QJsonArray panels;
    for (const QString &name : names) {
        auto *dock = registry->dockByName(name);
        QJsonObject panel {
            { "name", name },
            { "title", dockTitle(name) },
        };
        if (!dock) {
            panel["missing"] = true;
            panels.append(panel);
            continue;
        }

        QString groupId;
        QJsonArray groupNames;
        for (auto *group : registry->groups()) {
            const auto docks = group->dockWidgets();
            bool contains = false;
            for (auto *other : docks) {
                if (other == dock) {
                    contains = true;
                    break;
                }
            }
            if (!contains)
                continue;
            for (auto *other : docks)
                groupNames.append(other->uniqueName());
            if (!docks.isEmpty())
                groupId = docks.constFirst()->uniqueName();
            break;
        }

        panel["open"] = dock->isOpen();
        // A closed dock has no meaningful window placement; KDDW 2.5.1 can
        // report isFloating()==true for a dock that was tabbed and then
        // closed. Normalise it so the envelope stays stable.
        panel["floating"] = dock->isOpen() && dock->isFloating();
        panel["tabbed"] = dock->isTabbed();
        panel["tabIndex"] = dock->tabIndex();
        panel["groupId"] = groupId;
        panel["tabGroup"] = groupNames;
        panels.append(panel);
    }

    QJsonArray groups;
    for (auto *group : registry->groups()) {
        const auto docks = group->dockWidgets();
        if (docks.isEmpty())
            continue;
        QJsonArray groupDocks;
        QJsonArray tabOrder;
        for (auto *dock : docks) {
            groupDocks.append(dock->uniqueName());
            tabOrder.append(dock->title());
        }
        groups.append(QJsonObject {
            { "docks", groupDocks },
            { "tabOrder", tabOrder },
            { "currentIndex", group->currentIndex() },
        });
    }

    int openCount = 0;
    int floatingCount = 0;
    for (const auto &value : panels) {
        const auto panel = value.toObject();
        if (panel.value("open").toBool())
            ++openCount;
        if (panel.value("floating").toBool())
            ++floatingCount;
    }

    KDDockWidgets::LayoutSaver saver;
    const QByteArray bytes = saver.serializeLayout();
    const QJsonObject layout = QJsonDocument::fromJson(bytes).object();

    return QJsonObject {
        { "schema", QString::fromLatin1(kSchema) },
        { "schemaVersion", kSchemaVersion },
        { "app", QStringLiteral("FerrousStudio") },
        { "kddwVersion", kddwVersion() },
        { "qtVersion", QString::fromLatin1(qVersion()) },
        { "savedAt", QDateTime::currentDateTimeUtc().toString(Qt::ISODate) },
        { "layoutVersion", m_layoutVersion },
        { "workspace", QJsonObject {
                           { "panels", panels },
                           { "groups", groups },
                           { "openCount", openCount },
                           { "floatingCount", floatingCount },
                       } },
        { "layout", layout },
    };
}

bool DockLayoutController::validateEnvelope(const QJsonObject &envelope, QString *error) const
{
    const auto fail = [error](const QString &message) {
        if (error)
            *error = message;
        return false;
    };

    if (envelope.value("schema").toString() != QString::fromLatin1(kSchema))
        return fail(QStringLiteral("unknown schema '%1'").arg(envelope.value("schema").toString()));
    if (envelope.value("schemaVersion").toInt(-1) != kSchemaVersion)
        return fail(QStringLiteral("unsupported schemaVersion %1")
                        .arg(envelope.value("schemaVersion").toInt(-1)));
    if (envelope.value("kddwVersion").toString() != kddwVersion())
        return fail(QStringLiteral("KDDW version mismatch: file %1, linked %2")
                        .arg(envelope.value("kddwVersion").toString(), kddwVersion()));

    const QJsonObject layout = envelope.value("layout").toObject();
    if (layout.isEmpty())
        return fail(QStringLiteral("missing KDDW layout projection"));
    if (layout.value("serializationVersion").toInt(-1) != 3)
        return fail(QStringLiteral("unexpected KDDW serializationVersion %1 (pinned to 3)")
                        .arg(layout.value("serializationVersion").toInt(-1)));

    const QJsonArray mainWindows = layout.value("mainWindows").toArray();
    if (mainWindows.isEmpty())
        return fail(QStringLiteral("layout has no main window"));
    bool foundMain = false;
    for (const auto &value : mainWindows) {
        const auto window = value.toObject();
        if (window.value("uniqueName").toString() == QString::fromLatin1(kMainWindowName))
            foundMain = true;
    }
    if (!foundMain)
        return fail(QStringLiteral("layout is not anchored to %1")
                        .arg(QString::fromLatin1(kMainWindowName)));

    const QStringList manifestList = panelNames();
    const QSet<QString> manifest(manifestList.begin(), manifestList.end());

    // Every dock known to KDDW must be part of the manifest. This is the
    // preflight that a raw LayoutSaver blob lacks: unknown ids otherwise get
    // silently accepted/floated by KDDW 2.5.1.
    const QJsonArray allDocks = layout.value("allDockWidgets").toArray();
    QSet<QString> savedNames;
    for (const auto &value : allDocks) {
        const QString name = value.toObject().value("uniqueName").toString();
        if (!manifest.contains(name))
            return fail(QStringLiteral("unknown dock id '%1' in saved layout").arg(name));
        if (savedNames.contains(name))
            return fail(QStringLiteral("duplicate dock id '%1' in saved layout").arg(name));
        savedNames.insert(name);
    }
    if (savedNames != manifest)
        return fail(QStringLiteral("saved layout dock set (%1) does not match the panel manifest (%2)")
                        .arg(QStringList(savedNames.begin(), savedNames.end()).join(','),
                             panelNames().join(',')));

    const QJsonArray closed = layout.value("closedDockWidgets").toArray();
    for (const auto &value : closed) {
        const QString name = value.toString();
        if (!manifest.contains(name))
            return fail(QStringLiteral("unknown closed dock id '%1'").arg(name));
    }

    const auto checkFrames = [&](const QJsonObject &multiSplitter) -> bool {
        const QJsonObject frames = multiSplitter.value("frames").toObject();
        for (auto it = frames.begin(); it != frames.end(); ++it) {
            const auto frame = it.value().toObject();
            const QJsonArray docks = frame.value("dockWidgets").toArray();
            if (docks.isEmpty())
                return fail(QStringLiteral("layout frame '%1' has no dock widgets").arg(it.key()));
            for (const auto &dockValue : docks) {
                const QString name = dockValue.toString();
                if (!manifest.contains(name))
                    return fail(QStringLiteral("unknown dock id '%1' in frame").arg(name));
            }
            const int tabIndex = frame.value("currentTabIndex").toInt(0);
            if (tabIndex < 0 || tabIndex >= docks.size())
                return fail(QStringLiteral("frame '%1' currentTabIndex %2 is out of range")
                                .arg(it.key())
                                .arg(tabIndex));
        }
        return true;
    };

    for (const auto &value : mainWindows) {
        if (!checkFrames(value.toObject().value("multiSplitterLayout").toObject()))
            return false;
    }

    const QJsonArray floating = layout.value("floatingWindows").toArray();
    for (const auto &value : floating) {
        const auto window = value.toObject();
        if (!checkFrames(window.value("multiSplitterLayout").toObject()))
            return false;
    }

    // The Ferrous manifest is canonical: all seventeen panels must be present and
    // uniquely described. Closed-by-default docks (Browser, Soundboard, TikTok
    // LIVE, TikTok LIVE Chat, Multiview, Vertical, Ferrous Link) still appear
    // with `open: false`; that is the closed-dock entry for this schema.
    const QJsonArray panels = envelope.value("workspace").toObject().value("panels").toArray();
    if (panels.size() != manifest.size())
        return fail(QStringLiteral("workspace manifest has %1 panels, expected %2")
                        .arg(panels.size())
                        .arg(manifest.size()));
    QSet<QString> manifestNames;
    for (const auto &value : panels) {
        const QString name = value.toObject().value("name").toString();
        if (!manifest.contains(name))
            return fail(QStringLiteral("workspace manifest contains unknown panel '%1'").arg(name));
        if (manifestNames.contains(name))
            return fail(QStringLiteral("workspace manifest contains duplicate panel '%1'").arg(name));
        manifestNames.insert(name);
    }
    if (manifestNames != manifest)
        return fail(QStringLiteral("workspace manifest panel set does not match the panel list"));

    return true;
}

bool DockLayoutController::snapshotCurrent(QByteArray *bytes) const
{
    KDDockWidgets::LayoutSaver saver;
    *bytes = saver.serializeLayout();
    return !bytes->isEmpty();
}

bool DockLayoutController::verifyManifestState(const QJsonObject &workspace, QString *error) const
{
    const auto fail = [error](const QString &message) {
        if (error)
            *error = message;
        return false;
    };

    auto *registry = KDDockWidgets::DockRegistry::self();
    const QJsonArray panels = workspace.value("panels").toArray();
    int expectedOpen = 0;
    int expectedFloating = 0;
    for (const auto &value : panels) {
        const auto panel = value.toObject();
        const QString name = panel.value("name").toString();
        auto *dock = registry->dockByName(name);
        if (!dock)
            return fail(QStringLiteral("panel '%1' was not created").arg(name));
        if (dock->isOpen() != panel.value("open").toBool(true))
            return fail(QStringLiteral("panel '%1' open=%2, expected %3")
                            .arg(name)
                            .arg(dock->isOpen())
                            .arg(panel.value("open").toBool(true)));
        const bool expectedFloat = panel.value("open").toBool(true)
            && panel.value("floating").toBool();
        if (dock->isOpen() && dock->isFloating() != expectedFloat)
            return fail(QStringLiteral("panel '%1' floating=%2, expected %3")
                            .arg(name)
                            .arg(dock->isFloating())
                            .arg(expectedFloat));
        if (panel.value("open").toBool(true))
            ++expectedOpen;
        if (expectedFloat)
            ++expectedFloating;
    }

    int actualOpen = 0;
    int actualFloating = 0;
    for (const QString &name : panelNames()) {
        auto *dock = registry->dockByName(name);
        if (dock && dock->isOpen())
            ++actualOpen;
        if (dock && dock->isOpen() && dock->isFloating())
            ++actualFloating;
    }
    if (actualOpen != expectedOpen)
        return fail(QStringLiteral("open panel count %1, expected %2")
                        .arg(actualOpen)
                        .arg(expectedOpen));
    if (actualFloating != expectedFloating)
        return fail(QStringLiteral("floating panel count %1, expected %2")
                        .arg(actualFloating)
                        .arg(expectedFloating));

    // Do not require tab order here: KDDW 2.5.1's Qt Quick TabBar cannot
    // reorder tabs, and LayoutSaver does not reliably round-trip visual order.
    // We do require that tab groups keep the same membership.
    const QJsonArray savedGroups = workspace.value("groups").toArray();
    for (const auto &value : savedGroups) {
        const auto saved = value.toObject();
        const QJsonArray savedDocks = saved.value("docks").toArray();
        if (savedDocks.size() < 2)
            continue;
        QSet<QString> wanted;
        for (const auto &dock : savedDocks)
            wanted.insert(dock.toString());
        bool found = false;
        for (auto *group : registry->groups()) {
            QSet<QString> current;
            for (auto *dock : group->dockWidgets())
                current.insert(dock->uniqueName());
            if (current == wanted) {
                found = true;
                break;
            }
        }
        if (!found)
            return fail(QStringLiteral("tab group {%1} was not restored")
                            .arg(QStringList(wanted.begin(), wanted.end()).join(',')));
    }

    return true;
}

bool DockLayoutController::applyDefault(QString *error)
{
    if (m_defaultLayout.isEmpty()) {
        if (error)
            *error = QStringLiteral("default layout was not captured");
        return false;
    }
    const KDDockWidgets::RestoreOptions options =
        KDDockWidgets::RestoreOptions(KDDockWidgets::RestoreOption_RelativeToMainWindow)
        | KDDockWidgets::RestoreOption_CloseUnknownDockWidgets;
    KDDockWidgets::LayoutSaver saver(options);
    if (!saver.restoreLayout(m_defaultLayout)) {
        if (error)
            *error = QStringLiteral("LayoutSaver refused the default layout");
        return false;
    }
    return true;
}

bool DockLayoutController::save()
{
    if (m_storagePath.isEmpty()) {
        setStatus(QStringLiteral("save failed"), QStringLiteral("no storage path"));
        return false;
    }
    return saveTo(m_storagePath);
}

bool DockLayoutController::saveTo(const QString &path)
{
    const QString dir = QFileInfo(path).absolutePath();
    if (!QDir().mkpath(dir)) {
        setStatus(QStringLiteral("save failed"),
                  QStringLiteral("cannot create %1").arg(QDir::toNativeSeparators(dir)));
        return false;
    }

    // Read the previous version counter if this is an existing envelope.
    if (!path.isEmpty() && QFileInfo::exists(path)) {
        QFile previous(path);
        if (previous.open(QIODevice::ReadOnly)) {
            const auto doc = QJsonDocument::fromJson(previous.readAll());
            const int version = doc.object().value("layoutVersion").toInt(0);
            if (version > m_layoutVersion)
                m_layoutVersion = version;
        }
    }
    ++m_layoutVersion;

    const QJsonObject envelope = buildEnvelope();
    const QByteArray bytes = QJsonDocument(envelope).toJson(QJsonDocument::Indented);

    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly)) {
        setStatus(QStringLiteral("save failed"),
                  QStringLiteral("cannot open %1").arg(QDir::toNativeSeparators(path)));
        return false;
    }
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        setStatus(QStringLiteral("save failed"),
                  QStringLiteral("atomic write failed for %1")
                      .arg(QDir::toNativeSeparators(path)));
        return false;
    }

    if (m_storagePath != path) {
        m_storagePath = path;
        emit storagePathChanged();
    }
    emit availableChanged();
    emit layoutVersionChanged();
    setStatus(QStringLiteral("saved %1 layout v%2")
                  .arg(QFileInfo(path).fileName())
                  .arg(m_layoutVersion));
    qInfo().noquote() << "[layout] saved" << QDir::toNativeSeparators(path) << bytes.size()
                      << "bytes, version" << m_layoutVersion;
    return true;
}

bool DockLayoutController::restore()
{
    if (m_storagePath.isEmpty()) {
        setStatus(QStringLiteral("no saved layout"));
        return false;
    }
    return restoreFrom(m_storagePath);
}

bool DockLayoutController::restoreOnStartup()
{
    if (m_restoreAttempted)
        return true;
    m_restoreAttempted = true;

    if (!available()) {
        setStatus(QStringLiteral("default layout (no saved layout)"));
        qInfo().noquote() << "[layout] no saved layout at"
                          << QDir::toNativeSeparators(m_storagePath)
                          << "- keeping the default";
        return false;
    }
    return restoreFrom(m_storagePath);
}

bool DockLayoutController::restoreFrom(const QString &path)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        setStatus(QStringLiteral("restore failed"),
                  QStringLiteral("cannot open %1").arg(QDir::toNativeSeparators(path)));
        return false;
    }
    QJsonParseError parseError {};
    const auto doc = QJsonDocument::fromJson(file.readAll(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !doc.isObject()) {
        setStatus(QStringLiteral("restore refused"),
                  QStringLiteral("invalid JSON: %1").arg(parseError.errorString()));
        return false;
    }
    const QJsonObject envelope = doc.object();
    QString error;
    if (!validateEnvelope(envelope, &error)) {
        setStatus(QStringLiteral("restore refused"), error);
        qWarning().noquote() << "[layout] refused" << QDir::toNativeSeparators(path) << "-"
                             << error;
        return false;
    }

    QByteArray recovery;
    const bool haveRecovery = snapshotCurrent(&recovery);
    const QJsonObject workspace = envelope.value("workspace").toObject();
    const QByteArray layoutBytes =
        QJsonDocument(envelope.value("layout").toObject()).toJson(QJsonDocument::Compact);

    const KDDockWidgets::RestoreOptions options =
        KDDockWidgets::RestoreOptions(KDDockWidgets::RestoreOption_RelativeToMainWindow)
        | KDDockWidgets::RestoreOption_CloseUnknownDockWidgets;
    KDDockWidgets::LayoutSaver saver(options);
    const bool restored = saver.restoreLayout(layoutBytes);

    QString verifyError;
    const bool verified = restored && verifyManifestState(workspace, &verifyError);
    if (!verified) {
        QString reason = restored ? verifyError
                                  : QStringLiteral("LayoutSaver::restoreLayout() returned false");
        QString rollbackError;
        bool rollbackOk = false;
        if (haveRecovery) {
            KDDockWidgets::LayoutSaver rollback(options);
            rollbackOk = rollback.restoreLayout(recovery);
        }
        if (!rollbackOk) {
            QString defaultError;
            const bool defaultOk = applyDefault(&defaultError);
            if (!defaultOk) {
                setStatus(QStringLiteral("restore failed; default unavailable"),
                          QStringLiteral("%1; rollback: %2; default: %3")
                              .arg(reason, rollbackError.isEmpty()
                                               ? QStringLiteral("failed")
                                               : rollbackError,
                                   defaultError));
                return false;
            }
            setStatus(QStringLiteral("restore failed; default layout applied"), reason);
        } else {
            setStatus(QStringLiteral("restore failed; previous layout restored"), reason);
        }
        qWarning().noquote() << "[layout] restore rejected:" << reason
                             << "rollback=" << rollbackOk;
        return false;
    }

    const int version = envelope.value("layoutVersion").toInt(0);
    if (version != m_layoutVersion) {
        m_layoutVersion = version;
        emit layoutVersionChanged();
    }
    // A layout saved on a bigger monitor can restore a floating dock off the
    // current work area. Clamp after the restore so the dock is always reachable.
    const int clamped = clampFloatingToScreens();
    if (clamped > 0)
        qInfo().noquote() << "[layout] clamped" << clamped
                          << "floating window(s) into the work area";
    setStatus(QStringLiteral("restored layout v%1").arg(m_layoutVersion));
    qInfo().noquote() << "[layout] restored" << QDir::toNativeSeparators(path)
                      << "version" << m_layoutVersion;
    return true;
}

void DockLayoutController::captureDefault()
{
    QString ignored;
    if (snapshotCurrent(&m_defaultLayout))
        qInfo().noquote() << "[layout] captured default layout"
                          << m_defaultLayout.size() << "bytes";
    else
        qWarning() << "[layout] failed to capture the default layout";
}

bool DockLayoutController::resetToDefault()
{
    QString error;
    if (!applyDefault(&error)) {
        setStatus(QStringLiteral("reset failed"), error);
        return false;
    }
    setStatus(QStringLiteral("default layout applied"));
    qInfo().noquote() << "[layout] reset to default";
    return true;
}

bool DockLayoutController::tabPanel(const QString &dockName, const QString &intoName)
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    auto *dock = registry->dockByName(dockName);
    auto *into = registry->dockByName(intoName);
    if (!dock || !into) {
        setStatus(QStringLiteral("tab failed"),
                  QStringLiteral("unknown panel '%1' or '%2'")
                      .arg(dockName, intoName));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    if (dock->isFloating())
        dock->setFloating(false);
    into->addDockWidgetAsTab(dock);
    return dock->isTabbed();
}

bool DockLayoutController::floatPanel(const QString &name, int width, int height)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock) {
        setStatus(QStringLiteral("float failed"),
                  QStringLiteral("unknown panel '%1'").arg(name));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    if (!dock->isFloating()) {
        if (!dock->setFloating(true))
            return false;
        QQuickWindow *root = rootWindow();
        QScreen *screen = root ? root->screen() : QGuiApplication::primaryScreen();
        const QRect available = screen ? screen->availableGeometry() : QRect(0, 0, 1600, 900);
        const QRect rootGeo = root ? root->geometry() : available;
        QRect geo(rootGeo.right() + 40, rootGeo.top() + 90, width, height);
        if (!available.contains(geo)) {
            geo.moveRight(available.right() - 20);
            geo.moveTop(available.top() + 90);
            if (!available.contains(geo)) {
                geo.moveLeft(available.left() + 20);
                geo.moveTop(available.top() + 20);
            }
        }
        dock->setFloatingGeometry(geo);
    }
    // Also covers a dock that was already floating (its rect may predate a
    // monitor/DPI change).
    clampFloatingToScreens();
    return dock->isFloating();
}

bool DockLayoutController::isFloatingDockWindow(const QWindow *window) const
{
    if (!window || !window->isVisible() || window == rootWindow())
        return false;
    if (!qobject_cast<QQuickWindow *>(const_cast<QWindow *>(window)))
        return false;
    const QString title = window->title();
    if (title.isEmpty())
        return false;
    for (const QString &name : panelNames()) {
        if (title.contains(dockTitle(name), Qt::CaseInsensitive))
            return true;
    }
    return false;
}

int DockLayoutController::clampFloatingToScreens()
{
    constexpr int kMargin = 8;
    int changed = 0;
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        if (!isFloatingDockWindow(window))
            continue;
        QScreen *screen = window->screen();
        if (!screen)
            screen = QGuiApplication::primaryScreen();
        if (!screen)
            continue;
        const QRect available = screen->availableGeometry();
        const QRect geo = window->geometry();
        QRect clamped = geo;
        clamped.setWidth(qMin(geo.width(), qMax(240, available.width() - kMargin * 2)));
        clamped.setHeight(qMin(geo.height(), qMax(160, available.height() - kMargin * 2)));
        if (clamped.left() < available.left() + kMargin)
            clamped.moveLeft(available.left() + kMargin);
        if (clamped.right() > available.right() - kMargin)
            clamped.moveRight(available.right() - kMargin);
        if (clamped.top() < available.top() + kMargin)
            clamped.moveTop(available.top() + kMargin);
        if (clamped.bottom() > available.bottom() - kMargin)
            clamped.moveBottom(available.bottom() - kMargin);
        if (clamped == geo)
            continue;
        window->setGeometry(clamped);
        ++changed;
        qInfo().noquote() << "[layout] clamped floating window" << window->title()
                          << QStringLiteral("%1x%2+%3+%4 -> %5x%6+%7+%8")
                                 .arg(geo.width()).arg(geo.height())
                                 .arg(geo.x()).arg(geo.y())
                                 .arg(clamped.width()).arg(clamped.height())
                                 .arg(clamped.x()).arg(clamped.y())
                          << "| work area" << QStringLiteral("%1x%2+%3+%4")
                                 .arg(available.width()).arg(available.height())
                                 .arg(available.x()).arg(available.y());
    }
    return changed;
}

QString DockLayoutController::floatingBoundsReport() const
{
    QStringList parts;
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        if (!isFloatingDockWindow(window))
            continue;
        const QScreen *screen = window->screen() ? window->screen()
                                                 : QGuiApplication::primaryScreen();
        const QRect available = screen ? screen->availableGeometry() : QRect();
        const QRect geo = window->geometry();
        parts << QStringLiteral("%1 %2x%3+%4+%5 %6")
                     .arg(window->title())
                     .arg(geo.width()).arg(geo.height())
                     .arg(geo.x()).arg(geo.y())
                     .arg(available.contains(geo) ? QStringLiteral("inside")
                                                  : QStringLiteral("outside"));
    }
    return parts.join(QStringLiteral(" | "));
}

bool DockLayoutController::dockPanel(const QString &name)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock) {
        setStatus(QStringLiteral("dock failed"),
                  QStringLiteral("unknown panel '%1'").arg(name));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    if (dock->isFloating() && !dock->setFloating(false))
        return false;
    return !dock->isFloating();
}

bool DockLayoutController::activatePanel(const QString &name)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock) {
        setStatus(QStringLiteral("activate failed"),
                  QStringLiteral("unknown panel '%1'").arg(name));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    for (auto *group : KDDockWidgets::DockRegistry::self()->groups()) {
        const auto docks = group->dockWidgets();
        for (int index = 0; index < docks.size(); ++index) {
            if (docks.at(index) != dock)
                continue;
            group->setCurrentTabIndex(index);
            group->setCurrentDockWidget(dock);
            m_lastActivated = name;
            emit lastActivatedChanged();
            qInfo().noquote() << "[layout] activated panel" << name << "tab" << index
                              << "group current" << group->currentIndex();
            return dock->isCurrentTab();
        }
    }
    return false;
}

bool DockLayoutController::resizeFloating(const QString &name, int width, int height)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock || !dock->isOpen() || !dock->isFloating()) {
        setStatus(QStringLiteral("resize failed"),
                  QStringLiteral("panel '%1' is not floating").arg(name));
        return false;
    }
    QQuickWindow *fallback = nullptr;
    const QString title = dockTitle(name);
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        auto *quick = qobject_cast<QQuickWindow *>(window);
        if (!quick || window == rootWindow() || !window->isVisible())
            continue;
        if (!fallback)
            fallback = quick;
        if (window->title().contains(title, Qt::CaseInsensitive)) {
            window->resize(width, height);
            qInfo().noquote() << "[layout] resized floating" << name
                              << QStringLiteral("%1x%2").arg(width).arg(height);
            return true;
        }
    }
    if (fallback) {
        fallback->resize(width, height);
        qInfo().noquote() << "[layout] resized floating" << name
                          << QStringLiteral("%1x%2 (title fallback)").arg(width).arg(height);
        return true;
    }
    return false;
}

int DockLayoutController::panelWidth(const QString &name) const
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock || dock->isFloating())
        return 0;
    return dock->sizeInLayout().width();
}

bool DockLayoutController::resizePanel(const QString &name, int left, int top, int right,
                                       int bottom)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock || dock->isFloating()) {
        setStatus(QStringLiteral("resize failed"),
                  QStringLiteral("panel '%1' is not docked").arg(name));
        return false;
    }
    const auto before = dock->sizeInLayout();
    dock->resizeInLayout(left, top, right, bottom);
    const auto after = dock->sizeInLayout();
    qInfo().noquote() << "[layout] resize" << name
                      << QStringLiteral("%1x%2 -> %3x%4")
                             .arg(before.width()).arg(before.height())
                             .arg(after.width()).arg(after.height());
    return true;
}

QString DockLayoutController::layoutSummary() const
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    int present = 0;
    for (const QString &name : panelNames()) {
        if (registry->dockByName(name))
            ++present;
    }
    return QStringLiteral("panels=%1/%2 groups=%3 floating=%4")
        .arg(present)
        .arg(panelNames().size())
        .arg(registry->groups().size())
        .arg(registry->floatingWindows().size());
}

QString DockLayoutController::panelReport() const
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    QJsonArray panels;
    for (const QString &name : panelNames()) {
        auto *dock = registry->dockByName(name);
        if (!dock) {
            panels.append(QJsonObject { { "name", name }, { "missing", true } });
            continue;
        }
        QJsonArray groupDocks;
        for (auto *group : registry->groups()) {
            bool contains = false;
            for (auto *other : group->dockWidgets()) {
                if (other == dock) {
                    contains = true;
                    break;
                }
            }
            if (!contains)
                continue;
            for (auto *other : group->dockWidgets())
                groupDocks.append(other->uniqueName());
            break;
        }
        panels.append(QJsonObject {
            { "name", name },
            { "title", dock->title() },
            { "open", dock->isOpen() },
            { "floating", dock->isOpen() && dock->isFloating() },
            { "tabbed", dock->isTabbed() },
            { "tabIndex", dock->tabIndex() },
            { "tabGroup", groupDocks },
        });
    }

    QJsonArray groups;
    for (auto *group : registry->groups()) {
        QJsonArray docks;
        for (auto *dock : group->dockWidgets())
            docks.append(dock->uniqueName());
        groups.append(QJsonObject {
            { "docks", docks },
            { "currentIndex", group->currentIndex() },
        });
    }

    QJsonObject report {
        { "panels", panels },
        { "groups", groups },
        { "floatingWindows", registry->floatingWindows().size() },
        { "layoutVersion", m_layoutVersion },
        { "storagePath", m_storagePath },
        { "status", m_statusText },
        { "error", m_lastError },
    };
    return QString::fromUtf8(QJsonDocument(report).toJson(QJsonDocument::Compact));
}

bool DockLayoutController::captureRoot(const QString &file)
{
    QQuickWindow *root = rootWindow();
    if (!root)
        return false;
    const QString path = QFileInfo(file).isAbsolute()
        ? file
        : QDir(m_storagePath.isEmpty() ? QDir::currentPath()
                                       : QFileInfo(m_storagePath).absolutePath())
              .filePath(file);
    QDir().mkpath(QFileInfo(path).absolutePath());
    const QImage image = root->grabWindow();
    const bool ok = image.save(path);
    qInfo().noquote() << "[layout] capture root" << (ok ? "ok" : "failed")
                      << QDir::toNativeSeparators(path) << image.size();
    return ok;
}

bool DockLayoutController::captureFloating(const QString &file)
{
    QQuickWindow *root = rootWindow();
    const QString base = QFileInfo(file).isAbsolute()
        ? file
        : QDir(m_storagePath.isEmpty() ? QDir::currentPath()
                                       : QFileInfo(m_storagePath).absolutePath())
              .filePath(file);
    QDir().mkpath(QFileInfo(base).absolutePath());

    const QString suffix = QFileInfo(base).suffix();
    const QString stem = suffix.isEmpty() ? base
                                          : base.left(base.size() - suffix.size() - 1);
    int index = 0;
    bool any = false;
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        auto *quick = qobject_cast<QQuickWindow *>(window);
        if (!quick || window == root || !window->isVisible() || window->title().isEmpty())
            continue;
        const QString path = index == 0
            ? base
            : QStringLiteral("%1-%2.%3").arg(stem).arg(index + 1).arg(suffix);
        const QImage image = quick->grabWindow();
        const bool ok = image.save(path);
        any = any || ok;
        qInfo().noquote() << "[layout] capture floating" << (ok ? "ok" : "failed")
                          << QDir::toNativeSeparators(path) << image.size()
                          << "window" << window->title();
        ++index;
    }
    if (!any)
        qWarning() << "[layout] no visible floating window to capture";
    return any;
}

bool DockLayoutController::captureDesktop(const QString &file)
{
    QQuickWindow *root = rootWindow();
    QScreen *screen = root ? root->screen() : QGuiApplication::primaryScreen();
    if (!screen)
        return false;
    const QString path = QFileInfo(file).isAbsolute()
        ? file
        : QDir(m_storagePath.isEmpty() ? QDir::currentPath()
                                       : QFileInfo(m_storagePath).absolutePath())
              .filePath(file);
    QDir().mkpath(QFileInfo(path).absolutePath());
    const QPixmap pixmap = screen->grabWindow(0);
    const bool ok = pixmap.save(path);
    qInfo().noquote() << "[layout] capture desktop" << (ok ? "ok" : "failed")
                      << QDir::toNativeSeparators(path) << pixmap.size();
    return ok;
}
