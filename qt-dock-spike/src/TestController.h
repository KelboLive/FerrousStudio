#pragma once

#include <QElapsedTimer>
#include <QJsonArray>
#include <QJsonObject>
#include <QObject>
#include <QPointer>
#include <QString>
#include <QVector>

#include <functional>

class QQmlApplicationEngine;
class QQuickItem;
class QQuickWindow;

namespace KDDockWidgets {
namespace Core {
class DockWidget;
class Group;
}
}

/**
 * Drives the phase-1 spike and records machine-readable evidence.
 *
 * The demo itself is declarative QML. This class only acts as a C++ adapter
 * for things QML cannot conveniently do (LayoutSaver envelopes, tab reorder,
 * native-window inspection, synthetic drag and screenshots).
 */
class TestController : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString lastMessage READ lastMessage NOTIFY lastMessageChanged)

public:
    explicit TestController(QQmlApplicationEngine *engine, QObject *parent = nullptr);

    void setPhase(const QString &phase) { m_phase = phase; }
    void setShotsDir(const QString &dir) { m_shotsDir = dir; }
    void setLayoutPath(const QString &path) { m_layoutPath = path; }
    void setBadLayoutPath(const QString &path) { m_badLayoutPath = path; }

    QString lastMessage() const { return m_lastMessage; }

    // Called from Main.qml once the declarative layout has been built.
    Q_INVOKABLE void ready();

    // Toolbar actions for interactive use.
    Q_INVOKABLE bool saveLayoutInteractive();
    Q_INVOKABLE bool restoreLayoutInteractive();
    Q_INVOKABLE bool floatPanel(const QString &name);
    Q_INVOKABLE bool dockPanel(const QString &name);

Q_SIGNALS:
    void lastMessageChanged();

private:
    void beginPhase(const QString &phase);
    void runPhase1();
    void runRestorePhase();
    void runSidebarPhase();
    void runDpiPhase();

    void step(int ms, std::function<void()> fn);
    void scheduleNext();
    void setMessage(const QString &msg);

    QQuickWindow *rootWindow() const;
    QQuickItem *dockItem(const QString &name) const;
    KDDockWidgets::Core::DockWidget *dockByName(const QString &name) const;
    KDDockWidgets::Core::Group *groupForDock(const QString &name) const;

    QJsonObject dockState(const QString &name) const;
    QJsonArray allDockStates() const;
    QJsonArray screenInfo() const;
    QJsonArray nativeWindows() const;
    QJsonObject tabGroups() const;
    void snapshot(const QString &label);
    void captureFloatingWindows(const QString &prefix);

    bool captureWindow(const QString &file);
    bool captureDesktop(const QString &file);
    bool captureDesktop(const QString &file, bool record);

    bool syntheticDrag(const QString &name, const QPoint &targetGlobal, bool grabDuringDrag,
                       const QString &shotFile);

    bool saveLayout(const QString &path);
    bool restoreLayout(const QString &path);
    bool makeBadLayout(const QString &srcPath, const QString &dstPath);
    void recordCheck(const QString &key, bool ok, const QString &detail);
    void finish();

    QQmlApplicationEngine *m_engine = nullptr;
    QQuickWindow *m_rootWindow = nullptr;
    QString m_phase;
    QString m_shotsDir;
    QString m_layoutPath;
    QString m_badLayoutPath;
    QString m_lastMessage;

    QJsonObject m_report;
    QJsonArray m_checks;
    QJsonArray m_panels;
    QJsonArray m_events;
    QVector<QPair<int, std::function<void()>>> m_steps;

    bool m_restored = false;
    bool m_restoreReturn = false;
    QJsonObject m_stateBeforeBadRestore;
    bool m_dragFallback = false;
};
