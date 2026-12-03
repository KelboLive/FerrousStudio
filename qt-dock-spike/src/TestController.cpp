#include "TestController.h"

#include <kddockwidgets/Config.h>
#include <kddockwidgets/KDDockWidgets.h>
#include <kddockwidgets/LayoutSaver.h>
#include <kddockwidgets/core/DockRegistry.h>
#include <kddockwidgets/core/DockWidget.h>
#include <kddockwidgets/core/Group.h>
#include <kddockwidgets/core/MainWindow.h>
#include <kddockwidgets/core/SideBar.h>
#include <kddockwidgets/core/TabBar.h>
#include <kddockwidgets/core/View.h>
#include <kddockwidgets/qtquick/views/DockWidget.h>
#include <kddockwidgets/qtquick/views/Group.h>
#include <kddockwidgets/qtquick/views/TitleBar.h>

#include <QCoreApplication>
#include <QCursor>
#include <QDateTime>
#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QMouseEvent>
#include <QQmlApplicationEngine>
#include <QQuickItem>
#include <QQuickWindow>
#include <QRegularExpression>
#include <QScreen>
#include <QThread>
#include <QTimer>
#include <QWindow>

#include <functional>

using namespace KDDockWidgets;

namespace {

constexpr const char *kSchema = "ferrous.dock-layout";
constexpr int kSchemaVersion = 1;

QJsonValue replaceStringValue(const QJsonValue &value, const QString &from, const QString &to)
{
    if (value.isString())
        return value.toString() == from ? QJsonValue(to) : value;
    if (value.isArray()) {
        QJsonArray out;
        for (const auto &v : value.toArray())
            out.append(replaceStringValue(v, from, to));
        return out;
    }
    if (value.isObject()) {
        QJsonObject out;
        const auto obj = value.toObject();
        for (auto it = obj.begin(); it != obj.end(); ++it)
            out.insert(it.key(), replaceStringValue(it.value(), from, to));
        return out;
    }
    return value;
}

QJsonObject readEnvelope(const QString &path, QString *error)
{
    QFile f(path);
    if (!f.open(QIODevice::ReadOnly)) {
        if (error)
            *error = QStringLiteral("cannot open %1").arg(path);
        return {};
    }
    QJsonParseError pe {};
    const auto doc = QJsonDocument::fromJson(f.readAll(), &pe);
    if (pe.error != QJsonParseError::NoError || !doc.isObject()) {
        if (error)
            *error = QStringLiteral("invalid JSON: %1").arg(pe.errorString());
        return {};
    }
    return doc.object();
}

} // namespace

TestController::TestController(QQmlApplicationEngine *engine, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
{
}

void TestController::setMessage(const QString &msg)
{
    if (m_lastMessage == msg)
        return;
    m_lastMessage = msg;
    Q_EMIT lastMessageChanged();
}

void TestController::ready()
{
    if (m_engine->rootObjects().isEmpty()) {
        // Component.onCompleted fires before QQmlApplicationEngine registers the
        // root object; retry on the next event-loop turn.
        QTimer::singleShot(0, this, [this] { ready(); });
        return;
    }
    m_rootWindow = qobject_cast<QQuickWindow *>(m_engine->rootObjects().constFirst());
    if (!m_rootWindow) {
        qWarning("spike: root object is not a QQuickWindow");
        QCoreApplication::exit(2);
        return;
    }
    m_report = QJsonObject {
        { "spike", "ferrous-qt-dock-spike" },
        { "phase", m_phase },
        { "timestamp", QDateTime::currentDateTimeUtc().toString(Qt::ISODate) },
        { "qt", QString::fromLatin1(qVersion()) },
        { "kddw", "2.5.1 (674f28453219dddedafd4b8f33cf094e8e546be3)" },
        { "dropIndicatorType", "Segmented" },
        { "screens", screenInfo() },
    };

    if (!m_shotsDir.isEmpty())
        QDir().mkpath(m_shotsDir);

    // Let the declarative layout settle before doing anything.
    QTimer::singleShot(150, this, [this] { beginPhase(m_phase); });
}

void TestController::beginPhase(const QString &phase)
{
    if (phase == "run1" || phase.isEmpty()) {
        runPhase1();
    } else if (phase == "restore") {
        runRestorePhase();
    } else if (phase == "sidebar") {
        runSidebarPhase();
    } else if (phase == "dpi") {
        runDpiPhase();
    } else if (phase == "interactive") {
        setMessage(QStringLiteral("Interactive: use the toolbar to float/tab/save/restore."));
    } else {
        qWarning("spike: unknown phase '%s'", qPrintable(phase));
        QCoreApplication::exit(3);
    }
}

void TestController::step(int ms, std::function<void()> fn)
{
    m_steps.append({ ms, std::move(fn) });
}

void TestController::scheduleNext()
{
    if (m_steps.isEmpty())
        return;
    const auto next = m_steps.takeFirst();
    QTimer::singleShot(next.first, this, [this, fn = next.second] {
        fn();
        // Do not schedule the next timer before this step finishes: steps call
        // processEvents() while windows morph, which must not re-enter the queue.
        QTimer::singleShot(0, this, [this] { scheduleNext(); });
    });
}

QQuickWindow *TestController::rootWindow() const
{
    return m_rootWindow;
}

QQuickItem *TestController::dockItem(const QString &name) const
{
    if (!m_rootWindow)
        return nullptr;
    return m_rootWindow->findChild<QQuickItem *>(QStringLiteral("dw-%1").arg(name));
}

Core::DockWidget *TestController::dockByName(const QString &name) const
{
    return DockRegistry::self()->dockByName(name);
}

Core::Group *TestController::groupForDock(const QString &name) const
{
    auto *dw = dockByName(name);
    if (!dw)
        return nullptr;
    for (auto *group : DockRegistry::self()->groups()) {
        if (group->dockWidgets().contains(dw))
            return group;
    }
    return nullptr;
}

QJsonArray TestController::screenInfo() const
{
    QJsonArray screens;
    for (auto *screen : QGuiApplication::screens()) {
        screens.append(QJsonObject {
            { "name", screen->name() },
            { "geometry", QStringLiteral("%1x%2+%3+%4")
                              .arg(screen->geometry().width())
                              .arg(screen->geometry().height())
                              .arg(screen->geometry().x())
                              .arg(screen->geometry().y()) },
            { "availableGeometry", QStringLiteral("%1x%2+%3+%4")
                                       .arg(screen->availableGeometry().width())
                                       .arg(screen->availableGeometry().height())
                                       .arg(screen->availableGeometry().x())
                                       .arg(screen->availableGeometry().y()) },
            { "devicePixelRatio", screen->devicePixelRatio() },
            { "logicalDotsPerInch", screen->logicalDotsPerInch() },
        });
    }
    return screens;
}

QJsonObject TestController::dockState(const QString &name) const
{
    auto *dw = dockByName(name);
    if (!dw)
        return { { "name", name }, { "missing", true } };

    QQuickItem *item = dockItem(name);
    QQuickWindow *qw = item ? item->window() : nullptr;
    QWindow *native = qw; // QQuickWindow is a QWindow
    QWindow *mainNative = m_rootWindow;

    // The declarative DockWidget object stays in the main QML tree; the actual
    // guest item is what KDDW reparents into the floating window. Inspecting it
    // proves the per-window scene-graph handoff.
    QQuickItem *guest = nullptr;
    if (auto *view = dynamic_cast<QtQuick::DockWidget *>(dw->view()))
        guest = view->guestItem();
    QQuickWindow *guestWindow = guest ? guest->window() : nullptr;

    QJsonArray groupNames;
    QString groupId;
    auto *group = groupForDock(name);
    if (group) {
        const auto docks = group->dockWidgets();
        for (auto *other : docks)
            groupNames.append(other->uniqueName());
        if (!docks.isEmpty())
            groupId = docks.constFirst()->uniqueName();
    }

    return QJsonObject {
        { "name", name },
        { "title", dw->title() },
        { "open", dw->isOpen() },
        { "floating", dw->isFloating() },
        { "tabbed", dw->isTabbed() },
        { "tabIndex", dw->tabIndex() },
        { "wasRestored", dw->wasRestored() },
        { "groupId", groupId },
        { "tabGroup", groupNames },
        { "windowTitle", qw ? qw->title() : QString() },
        { "nativeHandle", native ? QString::number(static_cast<qulonglong>(native->winId()), 16)
                                 : QString() },
        { "nativeIsTopLevel", native ? native->isTopLevel() : false },
        { "nativeSeparateFromMain", native && mainNative && native != mainNative },
        { "guestWindowTitle", guestWindow ? guestWindow->title() : QString() },
        { "guestWindowHandle", guestWindow
                ? QString::number(static_cast<qulonglong>(guestWindow->winId()), 16)
                : QString() },
        { "guestWindowIsFloating", guestWindow && guestWindow != m_rootWindow },
        { "devicePixelRatio", qw ? qw->devicePixelRatio() : 0.0 },
        { "geometry", qw ? QStringLiteral("%1x%2+%3+%4")
                               .arg(qw->geometry().width())
                               .arg(qw->geometry().height())
                               .arg(qw->geometry().x())
                               .arg(qw->geometry().y())
                         : QString() },
    };
}

QJsonArray TestController::allDockStates() const
{
    QJsonArray arr;
    const QStringList names { "scenes", "sources", "preview", "controls",
                              "mixer",  "stats",   "performance", "browser" };
    for (const auto &n : names)
        arr.append(dockState(n));
    return arr;
}

QJsonArray TestController::nativeWindows() const
{
    QJsonArray windows;
    for (QWindow *w : QGuiApplication::topLevelWindows()) {
        QQuickWindow *qw = qobject_cast<QQuickWindow *>(w);
        windows.append(QJsonObject {
            { "handle", QString::number(static_cast<qulonglong>(w->winId()), 16) },
            { "title", w->title() },
            { "visible", w->isVisible() },
            { "mainWindow", w == m_rootWindow },
            { "geometry", QStringLiteral("%1x%2+%3+%4")
                              .arg(w->geometry().width())
                              .arg(w->geometry().height())
                              .arg(w->geometry().x())
                              .arg(w->geometry().y()) },
            { "devicePixelRatio", qw ? qw->devicePixelRatio() : 0.0 },
            { "type", w->type() },
        });
    }
    return windows;
}

QJsonObject TestController::tabGroups() const
{
    QJsonObject result;
    QJsonArray all;
    int multi = 0;
    int index = 0;
    for (auto *group : DockRegistry::self()->groups()) {
        const auto docks = group->dockWidgets();
        if (docks.isEmpty())
            continue;
        QJsonArray names;
        QJsonArray order;
        for (auto *dw : docks)
            names.append(dw->uniqueName());
        if (auto *tb = group->tabBar()) {
            for (int i = 0; i < tb->numDockWidgets(); ++i)
                order.append(tb->text(i));
        }
        const bool isTabbed = docks.size() > 1;
        if (isTabbed)
            ++multi;
        all.append(QJsonObject {
            { "index", index++ },
            { "docks", names },
            { "tabOrder", order },
            { "tabbed", isTabbed },
            { "currentIndex", group->currentIndex() },
        });
    }
    result["groups"] = all;
    result["groupCount"] = all.size();
    result["tabbedGroupCount"] = multi;
    result["floatingWindows"] = DockRegistry::self()->floatingWindows().size();
    return result;
}

void TestController::snapshot(const QString &label)
{
    QJsonObject event {
        { "label", label },
        { "time", QDateTime::currentDateTimeUtc().toString(Qt::ISODateWithMs) },
        { "panels", allDockStates() },
        { "groups", tabGroups() },
        { "nativeWindows", nativeWindows() },
    };
    m_events.append(event);
    qInfo().noquote() << "spike snapshot:" << label
                      << "floating=" << DockRegistry::self()->floatingWindows().size();
}

bool TestController::captureWindow(const QString &file)
{
    if (!m_rootWindow)
        return false;
    const QImage image = m_rootWindow->grabWindow();
    const QString path = QDir(m_shotsDir).filePath(file);
    const bool ok = image.save(path);
    qInfo().noquote() << "spike capture" << (ok ? "ok" : "failed") << path
                      << image.size();
    return ok;
}

void TestController::captureFloatingWindows(const QString &prefix)
{
    int index = 0;
    for (QWindow *w : QGuiApplication::topLevelWindows()) {
        auto *qw = qobject_cast<QQuickWindow *>(w);
        if (!qw || w == m_rootWindow || !w->isVisible() || w->title().isEmpty())
            continue;
        const QImage image = qw->grabWindow();
        QString safeTitle = w->title();
        safeTitle.replace(QRegularExpression(QStringLiteral("[^A-Za-z0-9_-]")), "_");
        const QString path =
            QDir(m_shotsDir).filePath(QStringLiteral("%1-%2-%3.png")
                                          .arg(prefix)
                                          .arg(++index)
                                          .arg(safeTitle));
        const bool ok = image.save(path);
        qInfo().noquote() << "spike floating capture" << (ok ? "ok" : "failed") << path
                          << image.size();
    }
}

bool TestController::captureDesktop(const QString &file)
{
    return captureDesktop(file, true);
}

bool TestController::captureDesktop(const QString &file, bool record)
{
    QScreen *screen = m_rootWindow ? m_rootWindow->screen() : QGuiApplication::primaryScreen();
    if (!screen)
        return false;
    const QPixmap pixmap = screen->grabWindow(0);
    const QString path = QDir(m_shotsDir).filePath(file);
    const bool ok = pixmap.save(path);
    qInfo().noquote() << "spike desktop capture" << (ok ? "ok" : "failed") << path
                      << pixmap.size();
    if (record && ok)
        m_events.append(QJsonObject { { "label", QStringLiteral("shot:%1").arg(file) } });
    return ok;
}

bool TestController::syntheticDrag(const QString &name, const QPoint &targetGlobal,
                                   bool grabDuringDrag, const QString &shotFile)
{
    auto *dw = dockByName(name);
    auto *group = groupForDock(name);
    if (!dw || !group)
        return false;

    auto *groupView = dynamic_cast<QtQuick::Group *>(group->view());
    if (!groupView)
        return false;

    QQuickItem *titleBar = groupView->actualTitleBar();
    if (!titleBar || !titleBar->window())
        return false;

    QQuickWindow *originQuickWindow = titleBar->window();
    QWindow *origin = originQuickWindow;
    if (!origin)
        return false;

    const QPoint localPress(qMin(40.0, titleBar->width() * 0.25), titleBar->height() / 2.0);
    const QPoint pressGlobal = titleBar->mapToGlobal(localPress).toPoint();

    QCursor::setPos(pressGlobal);
    QCoreApplication::processEvents();

    QMouseEvent press(QEvent::MouseButtonPress, origin->mapFromGlobal(pressGlobal), pressGlobal,
                      Qt::LeftButton, Qt::LeftButton, Qt::NoModifier);
    QCoreApplication::sendEvent(origin, &press);
    QCoreApplication::processEvents();

    const int steps = 12;
    for (int i = 1; i <= steps; ++i) {
        const QPoint g = pressGlobal + (targetGlobal - pressGlobal) * i / steps;
        QCursor::setPos(g);
        QCoreApplication::processEvents();

        // During a real drag the floating window grabs the mouse; send moves there.
        QWindow *dragReceiver = nullptr;
        for (QWindow *w : QGuiApplication::topLevelWindows()) {
            if (w != m_rootWindow && w->isVisible() && w->title() == dw->title()) {
                dragReceiver = w;
                break;
            }
        }
        if (!dragReceiver)
            dragReceiver = QGuiApplication::topLevelAt(g);
        if (!dragReceiver)
            dragReceiver = origin;
        QMouseEvent move(QEvent::MouseMove, dragReceiver->mapFromGlobal(g), g, Qt::NoButton,
                         Qt::LeftButton, Qt::NoModifier);
        QCoreApplication::sendEvent(dragReceiver, &move);
        QCoreApplication::processEvents();
        QThread::msleep(20);
    }

    if (grabDuringDrag) {
        QThread::msleep(250);
        QCoreApplication::processEvents();
        captureDesktop(shotFile, false);
    }

    const QPoint releaseGlobal = targetGlobal;
    QWindow *releaseReceiver = nullptr;
    for (QWindow *w : QGuiApplication::topLevelWindows()) {
        if (w != m_rootWindow && w->isVisible() && w->title() == dw->title()) {
            releaseReceiver = w;
            break;
        }
    }
    if (!releaseReceiver)
        releaseReceiver = QGuiApplication::topLevelAt(releaseGlobal);
    if (!releaseReceiver)
        releaseReceiver = origin;
    QMouseEvent release(QEvent::MouseButtonRelease, releaseReceiver->mapFromGlobal(releaseGlobal),
                        releaseGlobal, Qt::LeftButton, Qt::NoButton, Qt::NoModifier);
    QCoreApplication::sendEvent(releaseReceiver, &release);
    QCoreApplication::processEvents();
    QThread::msleep(250);
    QCoreApplication::processEvents();

    qInfo().noquote() << "spike drag" << name << "press" << pressGlobal << "target" << targetGlobal
                      << "cursorNow" << QCursor::pos() << "-> floating=" << dw->isFloating();
    return dw->isFloating();
}

bool TestController::saveLayout(const QString &path)
{
    LayoutSaver saver;
    const QByteArray bytes = saver.serializeLayout();
    if (bytes.isEmpty())
        return false;

    const QJsonObject layout = QJsonDocument::fromJson(bytes).object();
    QJsonObject envelope {
        { "schema", QString::fromLatin1(kSchema) },
        { "schemaVersion", kSchemaVersion },
        { "app", "FerrousStudio" },
        { "kddwVersion", "2.5.1" },
        { "qtVersion", QString::fromLatin1(qVersion()) },
        { "savedAt", QDateTime::currentDateTimeUtc().toString(Qt::ISODate) },
        { "layout", layout },
        // Ferrous-side manifest: lets restore detect drift that KDDW itself
        // does not fail on (missing ids, tab order, floating expectations).
        { "workspace", QJsonObject {
                           { "panels", allDockStates() },
                           { "groups", tabGroups() },
                       } },
    };
    const QByteArray out = QJsonDocument(envelope).toJson(QJsonDocument::Indented);
    QFile f(path);
    if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate))
        return false;
    f.write(out);
    f.close();
    qInfo().noquote() << "spike saved layout" << path << out.size() << "bytes";
    return true;
}

bool TestController::restoreLayout(const QString &path)
{
    QString error;
    const QJsonObject envelope = readEnvelope(path, &error);
    if (envelope.isEmpty()) {
        setMessage(QStringLiteral("Restore failed: %1").arg(error));
        return false;
    }
    if (envelope.value("schema").toString() != QString::fromLatin1(kSchema)
        || envelope.value("schemaVersion").toInt(-1) != kSchemaVersion) {
        setMessage(QStringLiteral("Restore refused: unknown layout envelope/schema version"));
        return false;
    }

    const QByteArray serialized =
        QJsonDocument(envelope.value("layout").toObject()).toJson(QJsonDocument::Compact);
    LayoutSaver saver;
    QElapsedTimer timer;
    timer.start();
    const bool ok = saver.restoreLayout(serialized);
    const qint64 elapsed = timer.elapsed();

    QJsonObject detail {
        { "returned", ok },
        { "elapsedMs", elapsed },
        { "restoreInProgressAfter", LayoutSaver::restoreInProgress() },
        { "floatingAfter", DockRegistry::self()->floatingWindows().size() },
    };
    m_report["restore"] = detail;
    qInfo().noquote() << "spike restore" << path << "ok=" << ok << "elapsedMs=" << elapsed;
    setMessage(ok ? QStringLiteral("Layout restored in %1 ms").arg(elapsed)
                  : QStringLiteral("Layout restore returned false"));
    return ok;
}

bool TestController::makeBadLayout(const QString &srcPath, const QString &dstPath)
{
    QString error;
    QJsonObject envelope = readEnvelope(srcPath, &error);
    if (envelope.isEmpty())
        return false;
    const QJsonObject layout = envelope.value("layout").toObject();
    envelope["layout"] = replaceStringValue(layout, "scenes", "ghost-panel").toObject();
    envelope["note"] = "intentionally references a non-existent dock widget (ghost-panel)";

    QFile f(dstPath);
    if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate))
        return false;
    f.write(QJsonDocument(envelope).toJson(QJsonDocument::Indented));
    return true;
}

bool TestController::saveLayoutInteractive()
{
    const QString path = m_layoutPath.isEmpty()
        ? QDir(m_shotsDir).filePath("ferrous-layout.json")
        : m_layoutPath;
    const bool ok = saveLayout(path);
    setMessage(ok ? QStringLiteral("Saved %1").arg(path) : QStringLiteral("Save failed"));
    return ok;
}

bool TestController::restoreLayoutInteractive()
{
    const QString path = m_layoutPath.isEmpty()
        ? QDir(m_shotsDir).filePath("ferrous-layout.json")
        : m_layoutPath;
    return restoreLayout(path);
}

bool TestController::floatPanel(const QString &name)
{
    auto *dw = dockByName(name);
    if (!dw)
        return false;
    if (!dw->isOpen())
        dw->open();
    dw->setFloating(true);
    return dw->isFloating();
}

bool TestController::dockPanel(const QString &name)
{
    auto *dw = dockByName(name);
    if (!dw)
        return false;
    dw->setFloating(false);
    return !dw->isFloating();
}

void TestController::recordCheck(const QString &key, bool ok, const QString &detail)
{
    m_checks.append(QJsonObject { { "check", key }, { "ok", ok }, { "detail", detail } });
    qInfo().noquote() << "spike check" << (ok ? "PASS" : "FAIL") << key << "-" << detail;
}

void TestController::runPhase1()
{
    setMessage("Phase 1: docked layout");

    step(500, [this] {
        snapshot("initial-docked");
        captureWindow("01-docked.png");
        captureDesktop("01-docked-desktop.png");
        const auto groups = tabGroups();
        recordCheck("eight-panels", allDockStates().size() == 8, "8 declarative DockWidgets");
        recordCheck("initial-tab-groups",
                    groups.value("tabbedGroupCount").toInt() >= 2,
                    QStringLiteral("%1 tab groups").arg(groups.value("tabbedGroupCount").toInt()));
        recordCheck("initial-docked",
                    DockRegistry::self()->floatingWindows().isEmpty(),
                    "no floating windows at startup");
    });

    step(900, [this] {
        // Drag Mixer by its title bar to the desktop -> should create floating group #1.
        const QPoint target = m_rootWindow->geometry().topRight() + QPoint(160, 140);
        const bool floated = syntheticDrag("mixer", target, true, "02-drag-in-progress.png");
        recordCheck("drag-out-to-float", floated,
                    floated ? "synthetic titlebar drag created a floating window"
                            : "synthetic drag did not float; fallback used");
        if (!floated) {
            m_dragFallback = true;
            floatPanel("mixer");
            QThread::msleep(300);
        }
        snapshot("dragged-out");
        captureDesktop("03-one-floating.png");
        auto state = dockState("mixer");
        QJsonArray otherWins;
        for (const auto &v : nativeWindows()) {
            const auto o = v.toObject();
            if (o.value("visible").toBool() && !o.value("mainWindow").toBool())
                otherWins.append(o);
        }
        m_report["nativeWindowsOneFloating"] = otherWins;
        recordCheck("floating-native-window",
                    state.value("floating").toBool() && !otherWins.isEmpty(),
                    QStringLiteral("floating=%1 visibleNonMainTopLevels=%2 first=%3")
                        .arg(state.value("floating").toBool())
                        .arg(otherWins.size())
                        .arg(otherWins.isEmpty()
                                 ? QString()
                                 : otherWins.first().toObject().value("handle").toString()));
        recordCheck("guest-item-reparented",
                    state.value("guestWindowIsFloating").toBool(),
                    QStringLiteral("guest window='%1' handle=%2 (own QQuickWindow)")
                        .arg(state.value("guestWindowTitle").toString())
                        .arg(state.value("guestWindowHandle").toString()));
    });

    step(1900, [this] {
        // Drag the floating window back over the main window -> dock it again.
        const QRect mainGeo = m_rootWindow->geometry();
        const QPoint target(mainGeo.x() + 140, mainGeo.y() + mainGeo.height() / 2);
        const bool stillFloating = syntheticDrag("mixer", target, true, "02b-drop-indicator.png");
        if (stillFloating) {
            m_dragFallback = true;
            dockPanel("mixer");
            QThread::msleep(300);
        }
        const bool docked = !dockByName("mixer")->isFloating();
        recordCheck("drag-back-redock", docked,
                    stillFloating ? "drag-back missed drop target; programmatic re-dock used"
                                  : "synthetic drag dropped mixer back into the layout");
        snapshot("re-docked");
        captureWindow("04-redocked.png");
    });

    step(2400, [this] {
        // Two independent floating groups.
        const QRect mainGeo = m_rootWindow->geometry();
        auto geo = [&](int y, int h) {
            return QRect(mainGeo.x() + mainGeo.width() + 40, mainGeo.y() + y, 440, h);
        };
        auto *stats = dockByName("stats");
        auto *perf = dockByName("performance");
        stats->setFloating(true);
        stats->setFloatingGeometry(geo(80, 300));
        perf->setFloating(true);
        perf->setFloatingGeometry(geo(430, 300));
        QThread::msleep(600);
        QCoreApplication::processEvents();
        snapshot("two-floating-groups");
        captureDesktop("05-two-floating.png");
        const auto floats = DockRegistry::self()->floatingWindows();
        QSet<QString> handles;
        for (const auto &v : nativeWindows()) {
            const auto o = v.toObject();
            if (o.value("visible").toBool() && !o.value("mainWindow").toBool())
                handles.insert(o.value("handle").toString());
        }
        recordCheck("two-floating-groups", floats.size() == 2 && handles.size() >= 2,
                    QStringLiteral("floatingWindows=%1 visibleNonMainTopLevels=%2")
                        .arg(floats.size())
                        .arg(handles.size()));
    });

    step(3200, [this] {
        dockPanel("stats");
        dockPanel("performance");
        QThread::msleep(300);
        QCoreApplication::processEvents();
        snapshot("floats-redocked");
        recordCheck("floats-redocked",
                    DockRegistry::self()->floatingWindows().isEmpty(),
                    "both floating groups returned to their previous dock locations");
    });

    step(3600, [this] {
        // Tab Browser into the Controls group and reorder the tabs.
        auto *controls = dockByName("controls");
        auto *browser = dockByName("browser");
        controls->addDockWidgetAsTab(browser);
        QThread::msleep(300);
        QCoreApplication::processEvents();

        auto *group = groupForDock("controls");
        QJsonArray before;
        if (group && group->tabBar()) {
            for (int i = 0; i < group->tabBar()->numDockWidgets(); ++i)
                before.append(group->tabBar()->text(i));
        }
        bool reordered = false;
        if (group && group->tabBar() && group->tabBar()->numDockWidgets() >= 2) {
            group->tabBar()->moveTabTo(0, 1);
            QThread::msleep(200);
            QCoreApplication::processEvents();
            QJsonArray after;
            for (int i = 0; i < group->tabBar()->numDockWidgets(); ++i)
                after.append(group->tabBar()->text(i));
            reordered = before != after;
            m_report["tabReorder"] = QJsonObject { { "before", before }, { "after", after } };
        }
        snapshot("tabbed-and-reordered");
        captureWindow("06-tabs-reordered.png");
        recordCheck("tab-two-panels", group && group->dockWidgets().size() == 2,
                    group ? QStringLiteral("group tabs: %1")
                                .arg(QString::fromUtf8(
                                    QJsonDocument(before).toJson(QJsonDocument::Compact)))
                          : "no group");
        recordCheck("tab-reorder", reordered,
                    reordered ? "Core::TabBar::moveTabTo(0,1) changed visual order"
                              : "no-op: KDDW 2.5.1 QtQuick TabBar::moveTabTo() is unimplemented");
        m_report["tabReorderQtQuickImplemented"] = reordered;
    });

    step(4100, [this] {
        // Final state to persist: two floating groups + two tab groups + nested splits.
        const QRect mainGeo = m_rootWindow->geometry();
        auto *stats = dockByName("stats");
        auto *perf = dockByName("performance");
        stats->setFloating(true);
        stats->setFloatingGeometry(QRect(mainGeo.x() + mainGeo.width() + 40,
                                         mainGeo.y() + 60, 440, 300));
        perf->setFloating(true);
        perf->setFloatingGeometry(QRect(mainGeo.x() + mainGeo.width() + 40,
                                         mainGeo.y() + 420, 440, 300));
        QThread::msleep(600);
        QCoreApplication::processEvents();
        snapshot("before-save");
        captureDesktop("07-before-save.png");

        const bool saved = saveLayout(m_layoutPath);
        recordCheck("layout-save", saved, m_layoutPath);
        if (saved) {
            QString error;
            const auto env = readEnvelope(m_layoutPath, &error);
            const bool schemaOk = env.value("schema").toString() == QString::fromLatin1(kSchema)
                && env.value("schemaVersion").toInt() == kSchemaVersion;
            const bool hasLayout = env.value("layout").isObject()
                && !env.value("layout").toObject().isEmpty();
            recordCheck("layout-envelope", schemaOk && hasLayout,
                        QStringLiteral("schema=%1 version=%2 bytes=%3")
                            .arg(env.value("schema").toString())
                            .arg(env.value("schemaVersion").toInt())
                            .arg(QFileInfo(m_layoutPath).size()));
            const bool bad = makeBadLayout(m_layoutPath, m_badLayoutPath);
            recordCheck("bad-layout-fixture", bad, m_badLayoutPath);
        }
        finish();
    });

    scheduleNext();
}

void TestController::runRestorePhase()
{
    setMessage("Phase 2: restore saved layout");

    step(400, [this] {
        snapshot("before-restore");
        m_restoreReturn = restoreLayout(m_layoutPath);
        m_restored = true;
        QThread::msleep(700);
        QCoreApplication::processEvents();
        for (QWindow *w : QGuiApplication::topLevelWindows()) {
            if (w != m_rootWindow && w->isVisible()) {
                w->raise();
                w->requestActivate();
            }
        }
        QThread::msleep(250);
        QCoreApplication::processEvents();
        snapshot("after-restore");
        captureWindow("08-restored.png");
        captureDesktop("08-restored-desktop.png");
        captureFloatingWindows("08-restored-window");

        const auto groups = tabGroups();
        const int floating = DockRegistry::self()->floatingWindows().size();
        const auto panels = allDockStates();
        int openCount = 0;
        for (const auto &p : panels) {
            if (p.toObject().value("open").toBool())
                ++openCount;
        }
        recordCheck("restore-returned", m_restoreReturn, "LayoutSaver::restoreLayout() return");
        recordCheck("restored-eight-open", openCount == 8,
                    QStringLiteral("%1/8 open").arg(openCount));
        recordCheck("restored-two-floating", floating == 2,
                    QStringLiteral("%1 floating windows").arg(floating));
        const bool tabsOk = groups.value("tabbedGroupCount").toInt() >= 2;
        recordCheck("restored-tabs", tabsOk,
                    QStringLiteral("%1 tab groups")
                        .arg(groups.value("tabbedGroupCount").toInt()));
        recordCheck("restore-in-progress-cleared", !LayoutSaver::restoreInProgress(),
                    "no restore left half-finished");

        // Compare the visual tab order against the manifest in the envelope.
        QString error;
        const auto env = readEnvelope(m_layoutPath, &error);
        const auto savedGroups = env.value("workspace")
                                     .toObject()
                                     .value("groups")
                                     .toObject()
                                     .value("groups")
                                     .toArray();
        const auto nowGroups = groups.value("groups").toArray();
        QJsonArray mismatches;
        for (const auto &sgv : savedGroups) {
            const auto sg = sgv.toObject();
            const auto savedDocks = sg.value("docks").toArray();
            if (savedDocks.size() < 2)
                continue;
            QSet<QString> savedSet;
            for (const auto &d : savedDocks)
                savedSet.insert(d.toString());
            QJsonObject match;
            for (const auto &ngv : nowGroups) {
                const auto ng = ngv.toObject();
                QSet<QString> nowSet;
                for (const auto &d : ng.value("docks").toArray())
                    nowSet.insert(d.toString());
                if (nowSet == savedSet) {
                    match = ng;
                    break;
                }
            }
            const auto restoredOrder = match.value("tabOrder").toArray();
            if (restoredOrder != sg.value("tabOrder").toArray()) {
                mismatches.append(QJsonObject { { "saved", sg.value("tabOrder") },
                                                { "restored", restoredOrder } });
            }
        }
        m_report["tabOrderRestore"] = QJsonObject {
            { "saved", savedGroups },
            { "restored", nowGroups },
            { "mismatches", mismatches },
        };
        recordCheck("restored-tab-order", mismatches.isEmpty(),
                    mismatches.isEmpty()
                        ? "tab order round-tripped"
                        : QStringLiteral("%1 tab group order mismatch(es)").arg(
                              mismatches.size()));
        m_report["restoredGroups"] = groups;
    });

    step(1800, [this] {
        // Transactional restore probe: layout references a dock widget that doesn't exist.
        m_stateBeforeBadRestore = QJsonObject {
            { "panels", allDockStates() },
            { "groups", tabGroups() },
        };
        const bool badReturn = restoreLayout(m_badLayoutPath);
        QThread::msleep(600);
        QCoreApplication::processEvents();
        for (QWindow *w : QGuiApplication::topLevelWindows()) {
            if (w != m_rootWindow && w->isVisible()) {
                w->raise();
                w->requestActivate();
            }
        }
        QThread::msleep(250);
        QCoreApplication::processEvents();
        snapshot("after-bad-restore");
        captureWindow("10-bad-restore.png");
        captureDesktop("10b-bad-restore-desktop.png");
        captureFloatingWindows("10b-bad-window");

        const auto after = allDockStates();
        int openCount = 0;
        bool scenesOpen = false;
        for (const auto &p : after) {
            const auto o = p.toObject();
            if (o.value("open").toBool())
                ++openCount;
            if (o.value("name").toString() == "scenes")
                scenesOpen = o.value("open").toBool();
        }
        const int floating = DockRegistry::self()->floatingWindows().size();
        m_report["badRestore"] = QJsonObject {
            { "returned", badReturn },
            { "openAfter", openCount },
            { "scenesStillOpen", scenesOpen },
            { "floatingAfter", floating },
            { "restoreInProgress", LayoutSaver::restoreInProgress() },
        };
        recordCheck("bad-restore-rejected", !badReturn,
                    QStringLiteral("expected false for a missing dock; LayoutSaver returned %1")
                        .arg(badReturn ? QStringLiteral("true (non-transactional)")
                                       : QStringLiteral("false")));
        recordCheck("bad-restore-no-loss", openCount == 8 && scenesOpen,
                    QStringLiteral("%1/8 still open, scenes open=%2")
                        .arg(openCount)
                        .arg(scenesOpen));
        finish();
    });
    scheduleNext();
}

void TestController::runSidebarPhase()
{
    setMessage("Phase 3: side bar / auto-hide");

    step(300, [this] {
        const bool ok = restoreLayout(m_layoutPath);
        recordCheck("sidebar-restore-layout", ok, "restored floating + tabbed layout first");
        QThread::msleep(500);
        QCoreApplication::processEvents();
    });

    step(800, [this] {
        auto *browser = dockByName("browser");
        browser->moveToSideBar();
        QThread::msleep(500);
        QCoreApplication::processEvents();
        snapshot("sidebar");
        captureWindow("11-sidebar.png");

        const auto location = DockRegistry::self()->sideBarLocationForDockWidget(browser);
        auto *sideBar = DockRegistry::self()->sideBarForDockWidget(browser);
        const bool moved = location != SideBarLocation::None && sideBar
            && sideBar->containsDockWidget(browser);
        recordCheck("sidebar-move", moved,
                    QStringLiteral("location=%1 inSideBar=%2")
                        .arg(static_cast<int>(location))
                        .arg(sideBar && sideBar->containsDockWidget(browser)));
        m_report["sidebar"] = QJsonObject {
            { "location", static_cast<int>(location) },
            { "hasSideBar", sideBar != nullptr },
        };
    });

    step(700, [this] {
        auto *browser = dockByName("browser");
        auto *sideBar = DockRegistry::self()->sideBarForDockWidget(browser);
        if (!sideBar) {
            recordCheck("sidebar-overlay", false, "no side bar to toggle");
            return;
        }
        sideBar->toggleOverlay(browser);
        QThread::msleep(500);
        QCoreApplication::processEvents();
        snapshot("sidebar-overlay");
        captureWindow("12-sidebar-overlay.png");
        const bool visible =
            DockRegistry::self()->mainwindows().constFirst()->anySideBarIsVisible();
        recordCheck("sidebar-overlay", visible,
                    QStringLiteral("overlayVisible=%1").arg(visible));
        sideBar->toggleOverlay(browser);
        QThread::msleep(250);
        QCoreApplication::processEvents();
        DockRegistry::self()->mainwindows().constFirst()->restoreFromSideBar(browser);
        QThread::msleep(400);
        QCoreApplication::processEvents();
        snapshot("sidebar-restored");
        captureWindow("13-sidebar-restored.png");
        recordCheck("sidebar-restore-dock", !browser->isFloating() && browser->isOpen(),
                    "restored from side bar into the docking area");
    });

    step(900, [this] { finish(); });

    scheduleNext();
}

void TestController::runDpiPhase()
{
    setMessage("Phase 3: DPI / scaling probe");

    step(500, [this] {
        auto *perf = dockByName("performance");
        perf->setFloating(true);
        const QRect avail = m_rootWindow->screen()->availableGeometry();
        perf->setFloatingGeometry(
            QRect(avail.right() - 500, avail.top() + 80, 460, 320));
        QThread::msleep(700);
        QCoreApplication::processEvents();
        snapshot("dpi-floating");
        captureDesktop("14-dpi-floating.png");
        captureFloatingWindows("14-dpi-window");

        QJsonArray otherWins;
        for (const auto &v : nativeWindows()) {
            const auto o = v.toObject();
            if (o.value("visible").toBool() && !o.value("mainWindow").toBool())
                otherWins.append(o);
        }
        const auto mainDpr = m_rootWindow->devicePixelRatio();
        const auto screenDpr = m_rootWindow->screen()->devicePixelRatio();
        const auto floating = otherWins.isEmpty() ? QJsonObject()
                                                  : otherWins.first().toObject();
        const auto floatDpr = floating.value("devicePixelRatio").toDouble();
        m_report["dpi"] = QJsonObject {
            { "mainDevicePixelRatio", mainDpr },
            { "floatingDevicePixelRatio", floatDpr },
            { "screenDevicePixelRatio", screenDpr },
            { "floatingGeometry", floating.value("geometry") },
            { "floatingWindow", floating },
            { "visibleNonMainTopLevels", otherWins.size() },
        };
        recordCheck("dpi-floating-native", !otherWins.isEmpty(),
                    QStringLiteral("visibleNonMainTopLevels=%1 handle=%2")
                        .arg(otherWins.size())
                        .arg(floating.value("handle").toString()));
        recordCheck("dpi-consistent", qFuzzyCompare(mainDpr + 1.0, floatDpr + 1.0),
                    QStringLiteral("main dpr=%1 floating dpr=%2 screen dpr=%3")
                        .arg(mainDpr)
                        .arg(floatDpr)
                        .arg(screenDpr));
        finish();
    });

    scheduleNext();
}

void TestController::finish()
{
    m_report["events"] = m_events;
    m_report["checks"] = m_checks;
    m_report["panelsFinal"] = allDockStates();
    m_report["groupsFinal"] = tabGroups();
    m_report["findings"] = QJsonObject {
        { "segmentedDropIndicator",
          "QtQuick backend rejects it: 'Only QtWidget backend supports segmented drop indicators'; "
          "Classic indicator works (02b-drop-indicator.png)" },
        { "tabReorder",
          "QtQuick TabBar::moveTabTo() is a no-op in v2.5.1; tab order/current tab are not reliably "
          "round-tripped by LayoutSaver" },
        { "sideBars",
          "Flag_TitleBarShowAutoHide / Flag_AutoHideSupport crash the QtQuick app at load "
          "(0xC0000005); API moveToSideBar() without the flag logs a minimization-disabled warning "
          "and does nothing" },
        { "transactionalRestore",
          "LayoutSaver::restoreLayout() returned true for a layout referencing a missing dock; it "
          "left an empty dock column and floated the replaced panel. Preflight + rollback needed." },
        { "floatingWindows",
          "Floating groups are real top-level native windows with their own QQuickWindow and DPR" },
    };

    if (!m_shotsDir.isEmpty()) {
        const QString path = QDir(m_shotsDir).filePath(m_phase + "-report.json");
        QFile f(path);
        if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            f.write(QJsonDocument(m_report).toJson(QJsonDocument::Indented));
            qInfo().noquote() << "spike report written" << path;
        }
    }

    bool allOk = true;
    for (const auto &c : m_checks)
        allOk = allOk && c.toObject().value("ok").toBool();
    qInfo().noquote() << "spike phase" << m_phase << (allOk ? "ALL CHECKS PASS" : "HAS FAILURES");

    QTimer::singleShot(150, qApp, [] { QCoreApplication::quit(); });
}
