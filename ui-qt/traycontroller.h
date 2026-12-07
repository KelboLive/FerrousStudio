#pragma once

#include <QObject>
#include <QPointer>
#include <QString>
#include <QWindow>

class QAction;
class QMenu;
class QSystemTrayIcon;
class QTimer;
class ControlsBridge;

// System-tray shell for the Qt app.
//
// The tray is a platform affordance, not a second UI: one QSystemTrayIcon with
// one QAction-driven menu. Show/Hide, Start/Stop recording and Start/Stop stream
// call exactly the methods the Session panel and the toolbar call on
// ControlsBridge, so the tray cannot drift from the buttons. The tooltip follows
// the two output slots event-driven, with a 1 Hz tick only while an output is
// starting or running (so the elapsed clock stays honest). No other timer runs.
//
// Closing the window to the tray is opt-in and persisted (`closeToTray`,
// default false). Main.qml only intercepts ApplicationWindow::closing while
// that preference is on and the tray exists; otherwise close keeps its old
// meaning. The preference is stored in an INI file (tray-settings.ini beside the
// layout in evidence runs) so a --verify launch never reads or writes the
// operator's choice.
class TrayController final : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool available READ available CONSTANT)
    Q_PROPERTY(bool closeToTray READ closeToTray WRITE setCloseToTray
                   NOTIFY closeToTrayChanged)
    Q_PROPERTY(bool windowVisible READ windowVisible NOTIFY windowVisibleChanged)

public:
    explicit TrayController(ControlsBridge *controls,
                            const QString &storagePath = QString(),
                            QObject *parent = nullptr);
    ~TrayController() override;

    bool available() const { return m_available; }
    bool closeToTray() const { return m_closeToTray; }
    void setCloseToTray(bool on);
    bool windowVisible() const;

    // Called from main.cpp once the QML window exists. QPointer keeps a late
    // window destruction (the QML engine scope ends before this object) safe.
    void setWindow(QWindow *window);
    // Evidence runs point this at <verify>/tray-settings.ini.
    void setStoragePath(const QString &path);

    Q_INVOKABLE void showWindow();
    Q_INVOKABLE void hideWindow();
    Q_INVOKABLE void toggleWindow();
    // One tray balloon per launch: "still running in the tray".
    Q_INVOKABLE void noteHiddenToTray();

signals:
    void closeToTrayChanged();
    void windowVisibleChanged();
    // The menu's Quit action. Main.qml runs Qt.quit() so the shell's own quit
    // path (and its logging) stays the single exit route.
    void quitRequested();

private:
    void buildMenu();
    void refresh();
    void updateTooltip();
    void loadPreference();
    void savePreference();

    ControlsBridge *m_controls = nullptr;
    QPointer<QWindow> m_window;

    QSystemTrayIcon *m_tray = nullptr;
    QMenu *m_menu = nullptr;
    QAction *m_showAction = nullptr;
    QAction *m_recordAction = nullptr;
    QAction *m_streamAction = nullptr;
    QAction *m_closeAction = nullptr;
    QAction *m_quitAction = nullptr;
    QTimer *m_tick = nullptr;

    QString m_storagePath;
    bool m_available = false;
    bool m_closeToTray = false;
    bool m_hintShown = false;
};
