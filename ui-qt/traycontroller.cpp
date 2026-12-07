#include "traycontroller.h"

#include "controlsbridge.h"

#include <QAction>
#include <QGuiApplication>
#include <QIcon>
#include <QMenu>
#include <QSettings>
#include <QSignalBlocker>
#include <QStandardPaths>
#include <QStringList>
#include <QSystemTrayIcon>
#include <QTimer>
#include <QWindow>

#include <QDebug>

namespace {

// The exe icon is embedded through the .rc and also registered as a Qt resource
// with this path (CMakeLists.txt -> qt_add_resources). The sheet glyph is the
// fallback for a build where the resource step did not run.
QIcon trayIcon()
{
    const QStringList candidates = {
        QStringLiteral(":/ferrous.ico"),
        QStringLiteral(":/qt/qml/FerrousShell/icons/record.svg"),
    };
    for (const QString &path : candidates) {
        const QIcon icon(path);
        if (!icon.isNull())
            return icon;
    }
    return QGuiApplication::windowIcon();
}

QString outputActionText(const OutputState *state, const QString &start,
                         const QString &stop, const QString &starting)
{
    if (state->pending())
        return starting;
    return state->state() == QLatin1String("running") ? stop : start;
}

QString outputTooltipPart(const OutputState *state, const QString &label)
{
    if (state->state() == QLatin1String("running")) {
        const QString elapsed = state->elapsedText();
        return elapsed.isEmpty() ? label : label + QLatin1Char(' ') + elapsed;
    }
    if (state->pending() || state->state() == QLatin1String("starting"))
        return label + QStringLiteral(" starting…");
    if (state->state() == QLatin1String("stopping"))
        return label + QStringLiteral(" stopping…");
    return {};
}

} // namespace

TrayController::TrayController(ControlsBridge *controls, const QString &storagePath,
                               QObject *parent)
    : QObject(parent)
    , m_controls(controls)
    , m_storagePath(storagePath.isEmpty()
                    ? QStandardPaths::writableLocation(QStandardPaths::AppDataLocation)
                      + QStringLiteral("/tray-settings.ini")
                    : storagePath)
{
    // m_storagePath is final before loadPreference(), so an evidence run never
    // reads the operator's choice even for one startup tick. createApplication
    // has already set the application/organisation names.
    m_available = QSystemTrayIcon::isSystemTrayAvailable();

    buildMenu();
    loadPreference();

    m_tick = new QTimer(this);
    m_tick->setInterval(1000);
    connect(m_tick, &QTimer::timeout, this, &TrayController::updateTooltip);

    if (m_controls != nullptr) {
        connect(m_controls, &ControlsBridge::statusChanged,
                this, &TrayController::refresh);
        connect(m_controls->record(), &OutputState::changed,
                this, &TrayController::refresh);
        connect(m_controls->stream(), &OutputState::changed,
                this, &TrayController::refresh);
    }

    if (m_available) {
        m_tray = new QSystemTrayIcon(trayIcon(), this);
        m_tray->setContextMenu(m_menu);
        connect(m_tray, &QSystemTrayIcon::activated, this,
                [this](QSystemTrayIcon::ActivationReason reason) {
                    if (reason == QSystemTrayIcon::Trigger
                        || reason == QSystemTrayIcon::DoubleClick) {
                        toggleWindow();
                    }
                });
        m_tray->show();
        qInfo().noquote() << "tray: available | menu:"
                          << (m_menu != nullptr ? "built" : "missing")
                          << "| store:" << m_storagePath;
    } else {
        qInfo().noquote() << "tray: not available (no notification area)";
    }

    refresh();
}

TrayController::~TrayController()
{
    if (m_tray != nullptr) {
        m_tray->hide();
        m_tray->setContextMenu(nullptr);
    }
    delete m_menu;
    m_menu = nullptr;
}

void TrayController::buildMenu()
{
    m_menu = new QMenu();

    m_showAction = m_menu->addAction(QStringLiteral("Show Ferrous Studio"));
    connect(m_showAction, &QAction::triggered, this, [this]() {
        if (windowVisible())
            hideWindow();
        else
            showWindow();
    });

    m_menu->addSeparator();

    m_recordAction = m_menu->addAction(QStringLiteral("Start recording"));
    connect(m_recordAction, &QAction::triggered, this, [this]() {
        if (m_controls == nullptr)
            return;
        if (m_controls->record()->state() == QLatin1String("running"))
            m_controls->stopRecord();
        else
            m_controls->startRecord();
    });

    m_streamAction = m_menu->addAction(QStringLiteral("Start stream"));
    connect(m_streamAction, &QAction::triggered, this, [this]() {
        if (m_controls == nullptr)
            return;
        if (m_controls->stream()->state() == QLatin1String("running"))
            m_controls->stopStream();
        else
            m_controls->startStream(QStringLiteral("{}"));
    });

    m_menu->addSeparator();

    m_closeAction = m_menu->addAction(QStringLiteral("Close to tray"));
    m_closeAction->setCheckable(true);
    connect(m_closeAction, &QAction::toggled, this, [this](bool on) {
        if (on == m_closeToTray)
            return;
        m_closeToTray = on;
        savePreference();
        emit closeToTrayChanged();
    });

    m_menu->addSeparator();

    m_quitAction = m_menu->addAction(QStringLiteral("Quit Ferrous Studio"));
    connect(m_quitAction, &QAction::triggered, this,
            &TrayController::quitRequested);
}

bool TrayController::windowVisible() const
{
    return !m_window.isNull() && m_window->isVisible();
}

void TrayController::setWindow(QWindow *window)
{
    if (m_window == window)
        return;
    if (!m_window.isNull())
        disconnect(m_window.data(), nullptr, this, nullptr);

    m_window = window;
    if (!m_window.isNull()) {
        connect(m_window, &QWindow::visibleChanged, this, [this]() {
            emit windowVisibleChanged();
            refresh();
        });
    }
    emit windowVisibleChanged();
    refresh();
}

void TrayController::setStoragePath(const QString &path)
{
    if (path.isEmpty() || path == m_storagePath)
        return;
    m_storagePath = path;
    loadPreference();
}

void TrayController::setCloseToTray(bool on)
{
    if (m_closeToTray == on)
        return;
    m_closeToTray = on;
    if (m_closeAction != nullptr && m_closeAction->isChecked() != on)
        m_closeAction->setChecked(on);
    savePreference();
    emit closeToTrayChanged();
}

void TrayController::showWindow()
{
    if (m_window.isNull())
        return;
    m_window->show();
    m_window->raise();
    m_window->requestActivate();
}

void TrayController::hideWindow()
{
    if (!m_window.isNull())
        m_window->hide();
}

void TrayController::toggleWindow()
{
    if (windowVisible())
        hideWindow();
    else
        showWindow();
}

void TrayController::noteHiddenToTray()
{
    if (m_tray == nullptr || m_hintShown || !QSystemTrayIcon::supportsMessages())
        return;
    m_hintShown = true;
    m_tray->showMessage(QStringLiteral("Ferrous Studio"),
                        QStringLiteral("Still running in the tray. "
                                       "Click the icon to reopen."),
                        QSystemTrayIcon::Information, 4000);
}

void TrayController::refresh()
{
    if (m_showAction != nullptr) {
        m_showAction->setText(windowVisible() ? QStringLiteral("Hide Ferrous Studio")
                                              : QStringLiteral("Show Ferrous Studio"));
    }

    if (m_controls != nullptr) {
        const OutputState *record = m_controls->record();
        const OutputState *stream = m_controls->stream();
        const bool ready = m_controls->available();

        if (m_recordAction != nullptr) {
            m_recordAction->setText(
                outputActionText(record, QStringLiteral("Start recording"),
                                 QStringLiteral("Stop recording"),
                                 QStringLiteral("Recording is starting…")));
            m_recordAction->setEnabled(ready && !record->pending());
        }

        if (m_streamAction != nullptr) {
            m_streamAction->setText(
                outputActionText(stream, QStringLiteral("Start stream"),
                                 QStringLiteral("Stop stream"),
                                 QStringLiteral("Stream is starting…")));
            m_streamAction->setEnabled(ready && !stream->pending());
        }

        const bool ticking = record->pending() || stream->pending()
            || record->state() == QLatin1String("running")
            || stream->state() == QLatin1String("running");
        if (m_tick != nullptr && m_tick->isActive() != ticking) {
            if (ticking)
                m_tick->start();
            else
                m_tick->stop();
        }
    }

    if (m_closeAction != nullptr && m_closeAction->isChecked() != m_closeToTray)
        m_closeAction->setChecked(m_closeToTray);

    updateTooltip();
}

void TrayController::updateTooltip()
{
    if (m_tray == nullptr)
        return;

    QStringList parts;
    if (m_controls != nullptr) {
        const QString record = outputTooltipPart(m_controls->record(),
                                                 QStringLiteral("Recording"));
        const QString stream = outputTooltipPart(m_controls->stream(),
                                                 QStringLiteral("Streaming"));
        if (!record.isEmpty())
            parts.append(record);
        if (!stream.isEmpty())
            parts.append(stream);
    }
    if (parts.isEmpty())
        parts.append(QStringLiteral("Idle"));
    m_tray->setToolTip(QStringLiteral("Ferrous Studio — ")
                       + parts.join(QStringLiteral(" · ")));
}

void TrayController::loadPreference()
{
    QSettings settings(m_storagePath, QSettings::IniFormat);
    const bool stored = settings.value(QStringLiteral("tray/closeToTray"), false).toBool();
    if (m_closeToTray != stored) {
        m_closeToTray = stored;
        emit closeToTrayChanged();
    }
    if (m_closeAction != nullptr && m_closeAction->isChecked() != m_closeToTray) {
        const QSignalBlocker blocker(m_closeAction);
        m_closeAction->setChecked(m_closeToTray);
    }
}

void TrayController::savePreference()
{
    if (m_storagePath.isEmpty())
        return;
    QSettings settings(m_storagePath, QSettings::IniFormat);
    settings.setValue(QStringLiteral("tray/closeToTray"), m_closeToTray);
    settings.sync();
}
