#pragma once

#include <QJsonObject>
#include <QObject>
#include <QString>
#include <QStringList>

class QQmlApplicationEngine;
class QQuickWindow;
class QWindow;

// Thin persistence/automation adapter around KDDockWidgets' LayoutSaver.
//
// The durable document is a small, versioned `ferrous.dock-layout` envelope:
// a panel manifest plus the raw KDDW LayoutSaver JSON as a *projection*. The
// projection is never trusted on its own:
//
//   * the envelope schema/version is validated;
//   * the KDDW serialization version and version string are pinned;
//   * every dock id in the projection is checked against the panel manifest
//     before LayoutSaver sees the bytes;
//   * the layout is snapshotted before restore and rolled back if the restored
//     state does not match the manifest (LayoutSaver is not transactional);
//   * if rollback also fails, the default layout captured at startup is
//     re-applied.
//
// LayoutSaver JSON remains an implementation detail. A future step can replace
// the `layout` object with a Ferrous plan (as in qt-layout-spike) without
// changing the envelope contract.
class DockLayoutController : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString storagePath READ storagePath NOTIFY storagePathChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusTextChanged)
    Q_PROPERTY(bool available READ available NOTIFY availableChanged)
    Q_PROPERTY(int layoutVersion READ layoutVersion NOTIFY layoutVersionChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusTextChanged)
    // Last panel made current through activatePanel() (View menu, keyboard
    // commands, verify). Used by the app-side dock keyboard route as a fallback
    // when KDDW reports no focused dock.
    Q_PROPERTY(QString lastActivated READ lastActivated NOTIFY lastActivatedChanged)
    // Compact JSON report of the last applyPlanJson() call (mapping, counts,
    // what could not be carried). Empty until a plan has been applied/refused.
    Q_PROPERTY(QString lastPlanReport READ lastPlanReport NOTIFY planStatusChanged)
    Q_PROPERTY(bool lastPlanApplied READ lastPlanApplied NOTIFY planStatusChanged)

public:
    explicit DockLayoutController(QObject *parent = nullptr);

    // Set after the QQmlApplicationEngine exists. The controller is declared
    // before the engine in main() so it outlives QML teardown; otherwise the
    // status-bar bindings briefly see a destroyed context property.
    void setEngine(QQmlApplicationEngine *engine) { m_engine = engine; }

    QString storagePath() const { return m_storagePath; }
    QString statusText() const { return m_statusText; }
    bool available() const;
    int layoutVersion() const { return m_layoutVersion; }
    QString lastError() const { return m_lastError; }
    QString lastActivated() const { return m_lastActivated; }
    QString lastPlanReport() const { return m_planReport; }
    bool lastPlanApplied() const { return m_planApplied; }

    void setStoragePath(const QString &path);

    // Canonical panel ids. Persisted in every envelope and checked on restore.
    static QStringList panelNames();
    static QString panelTitle(const QString &name);

    // Save/load the envelope at storagePath(). save() writes atomically with
    // QSaveFile; restore() validates, snapshots, restores and rolls back.
    Q_INVOKABLE bool save();
    Q_INVOKABLE bool restore();
    Q_INVOKABLE bool saveTo(const QString &path);
    Q_INVOKABLE bool restoreFrom(const QString &path);
    Q_INVOKABLE bool restoreOnStartup();

    // Capture the freshly built default layout, then re-apply it on demand.
    Q_INVOKABLE void captureDefault();
    Q_INVOKABLE bool resetToDefault();

    // Applies a `ferrous.layout.plan/1` document (as emitted by
    // `ferrous_migrate_layout_json` / the classic profile's `ui.layout`) onto
    // the manifest's KDDW docks. The plan is validated first; the live layout is
    // snapshotted before a single dock is touched; the rebuilt layout is
    // verified with the same manifest check restoreFrom() uses; on any
    // mismatch the snapshot is restored (and the startup default if that also
    // fails). No second rollback mechanism and no raw LayoutSaver JSON is
    // generated. Returns true only when the verified layout is the plan's.
    Q_INVOKABLE bool applyPlanJson(const QString &planJson);

    // Small automation helpers used by the toolbar and --verify run.
    Q_INVOKABLE bool tabPanel(const QString &dock, const QString &into);
    Q_INVOKABLE bool floatPanel(const QString &name, int width = 440, int height = 300);
    Q_INVOKABLE bool dockPanel(const QString &name);
    // Evidence only (--hide-panel <name>): close one panel once the startup layout is applied, so a
    // run can measure the engine with a preview the user genuinely cannot see.
    Q_INVOKABLE bool closePanel(const QString &name);
    // Makes `name` the current tab of its KDDW group (open first if closed).
    Q_INVOKABLE bool activatePanel(const QString &name);
    // Resizes the native KDDW floating window that currently holds `name`.
    Q_INVOKABLE bool resizeFloating(const QString &name, int width, int height);
    // Keeps every KDDW floating window inside the work area of its screen. A
    // layout saved on a 4K monitor and restored on a 1366x768 laptop otherwise
    // places docks partly (or wholly) off-screen with no way back. Runs after a
    // restore and after floatPanel(); returns the number of rects it changed.
    Q_INVOKABLE int clampFloatingToScreens();
    // "preview 440x300 at 1200,90 (screen 0,0,1092x614)" per floating window.
    Q_INVOKABLE QString floatingBoundsReport() const;
    // Geometry helper: KDDW's nested OnBottom splits can inherit a collapsed
    // width. The shell measures a panel after first layout and nudges the
    // centre preview to restore the intended default column width.
    Q_INVOKABLE int panelWidth(const QString &name) const;
    // Height of a docked panel in the layout. The bottom audio band is sized
    // the same way: measured after first layout, then nudged to its approved
    // 182 px instead of whatever share KDDW's bottom split inherited.
    Q_INVOKABLE int panelHeight(const QString &name) const;
    Q_INVOKABLE bool resizePanel(const QString &name, int left, int top, int right, int bottom);
    Q_INVOKABLE QString panelReport() const;
    Q_INVOKABLE QString layoutSummary() const;

    // Captures for evidence. Root is the main QQuickWindow; floating captures
    // each KDDW native floating window; desktop grabs the whole screen.
    Q_INVOKABLE bool captureRoot(const QString &file);
    Q_INVOKABLE bool captureFloating(const QString &file);
    Q_INVOKABLE bool captureDesktop(const QString &file);

signals:
    void storagePathChanged();
    void statusTextChanged();
    void availableChanged();
    void layoutVersionChanged();
    void lastActivatedChanged();
    void planStatusChanged();

private:
    QJsonObject buildEnvelope() const;
    bool validateEnvelope(const QJsonObject &envelope, QString *error) const;
    bool applyDefault(QString *error);
    bool verifyManifestState(const QJsonObject &workspace, QString *error) const;
    bool snapshotCurrent(QByteArray *bytes) const;
    QQuickWindow *rootWindow() const;
    bool isFloatingDockWindow(const QWindow *window) const;
    void setStatus(const QString &status, const QString &error = QString());

    QQmlApplicationEngine *m_engine = nullptr;
    QString m_storagePath;
    QString m_statusText = QStringLiteral("no layout loaded");
    QString m_lastError;
    QString m_lastActivated;
    QString m_planReport;
    bool m_planApplied = false;
    int m_layoutVersion = 0;
    QByteArray m_defaultLayout;
    bool m_restoreAttempted = false;
};
