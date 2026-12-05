#pragma once

#include <QAbstractNativeEventFilter>
#include <QByteArray>
#include <QGuiApplication>
#include <QObject>
#include <QTimer>
#include <QtGlobal>

#include <windows.h>

// Windows "Text size" (Settings > Accessibility > Text size) for the shell.
//
// The slider writes HKCU\Software\Microsoft\Accessibility\TextScaleFactor
// (a DWORD, 100..225). Before this bridge the shell pinned its font at 12 px
// and ignored it (docs/A11Y-GAPS.md §4, WCAG 1.4.4). The value is exposed to
// QML as `textScaleBridge.percent`; Theme.qml turns it into the integer type
// ramp and the text-bearing metrics, and main.cpp re-applies the application
// font (what KDDW's title bars and tabs inherit).
//
// No polling. The value is re-read
//   * when Windows broadcasts WM_SETTINGCHANGE to the shell's top-level window
//     (settled for 250 ms: the broadcast arrives several times), and
//   * when the application becomes active again, which is where a user lands
//     after dragging the slider in the Settings app.
// `FERROUS_TEXT_SCALE=<100..225>` replaces the registry value (QA and CI: a
// lane's run must not depend on the machine's accessibility setting).
class TextScaleBridge : public QObject, public QAbstractNativeEventFilter
{
    Q_OBJECT
    Q_PROPERTY(int percent READ percent NOTIFY percentChanged)

public:
    explicit TextScaleBridge(QObject *parent = nullptr)
        : QObject(parent), m_percent(readPercent())
    {
        m_settle.setSingleShot(true);
        m_settle.setInterval(250);
        connect(&m_settle, &QTimer::timeout, this, &TextScaleBridge::refresh);
        connect(qGuiApp, &QGuiApplication::applicationStateChanged, this,
                [this](Qt::ApplicationState state) {
                    if (state == Qt::ApplicationActive)
                        refresh();
                });
    }

    int percent() const { return m_percent; }

    static int readPercent()
    {
        bool ok = false;
        const int forced = qEnvironmentVariableIntValue("FERROUS_TEXT_SCALE", &ok);
        if (ok && forced > 0)
            return qBound(100, forced, 225);
        DWORD value = 100;
        DWORD size = sizeof(value);
        const LSTATUS status = RegGetValueW(HKEY_CURRENT_USER,
                                            L"Software\\Microsoft\\Accessibility",
                                            L"TextScaleFactor", RRF_RT_REG_DWORD, nullptr,
                                            &value, &size);
        if (status != ERROR_SUCCESS)
            return 100;
        return qBound(100, int(value), 225);
    }

    Q_INVOKABLE void refresh()
    {
        const int now = readPercent();
        if (now == m_percent)
            return;
        m_percent = now;
        emit percentChanged();
    }

    bool nativeEventFilter(const QByteArray &eventType, void *message, qintptr *) override
    {
        if (eventType != "windows_generic_MSG" && eventType != "windows_dispatcher_MSG")
            return false;
        const MSG *msg = static_cast<const MSG *>(message);
        if (msg != nullptr && msg->message == WM_SETTINGCHANGE)
            m_settle.start();
        return false;
    }

signals:
    void percentChanged();

private:
    int m_percent = 100;
    QTimer m_settle;
};
