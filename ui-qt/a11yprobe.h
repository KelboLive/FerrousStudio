#pragma once

#include <QObject>
#include <QPointer>
#include <QString>
#include <QStringList>
#include <QWindow>

// Keyboard / screen-reader probe for the accessibility pass
// (docs/VALIDATION.md, "Accessibility and DPI checklist").
//
// QML cannot ask two questions the pass is judged on, so this small QObject
// answers them through the real Qt paths instead of by reading properties:
//
//   * `focusOrder()` walks `QQuickItem::nextItemInFocusChain()` — the same
//     chain Tab uses — and reports each stop with its QAccessible role and
//     name. That is the focus-order map and the accessible-name audit in one.
//   * `sendKey()` posts a QKeyEvent to the root QQuickWindow, so Escape /
//     Return / Tab / Page Down travel the shipping key path (QQuickWindow ->
//     active focus item -> popup or control) rather than calling a handler
//     directly. A verify case can therefore prove "Escape closes this dialog"
//     instead of asserting `closePolicy` has the right bit.
//
// It is registered as the `a11yProbe` context property for every run; it
// holds no state and does nothing unless QML calls it.
class A11yProbe : public QObject
{
    Q_OBJECT

public:
    explicit A11yProbe(QObject *parent = nullptr);

    void setWindow(QWindow *window) { m_window = window; }

    // One line per Tab stop: "3|FerrousButton|scenes-add|Button|Add scene".
    // `maxStops` bounds a runaway chain.
    Q_INVOKABLE QStringList focusOrder(int maxStops = 96) const;

    // Stops whose accessible name is empty. A screen reader announces these as
    // a bare role ("button", "editing"). Expected to be empty.
    Q_INVOKABLE QStringList unnamedStops(int maxStops = 96) const;

    // "stops: 41 | unnamed: 0"
    Q_INVOKABLE QString chainSummary(int maxStops = 96) const;

    // Class / objectName / accessible name of the current focus item.
    Q_INVOKABLE QString describeActive() const;

    // Class / objectName / role / accessible name of any item. Names come from
    // `Accessible.name` first, then the control's own text (which Qt maps to the
    // accessible name for buttons, tabs and check boxes).
    Q_INVOKABLE QString describeItem(QObject *item) const;

    // Real key delivery to the root window (press + release).
    Q_INVOKABLE bool sendKey(int key, int modifiers = 0);
    // Same, to an explicit window: a floated panel is its own QQuickWindow, and a key event sent
    // to the root window never reaches its focus item.
    Q_INVOKABLE bool sendKeyTo(QObject *window, int key, int modifiers = 0);
    // Same, to the window of an item (a floated dock's panel), regardless of which window the
    // application currently considers focused. The pad grid is such a case in the full suite.
    Q_INVOKABLE bool sendKeyToItem(QObject *item, int key, int modifiers = 0);
    Q_INVOKABLE bool sendTab(bool backwards = false);
    Q_INVOKABLE bool sendEscape();
    Q_INVOKABLE bool sendReturn();
    Q_INVOKABLE bool sendPageDown();
    Q_INVOKABLE bool sendPageUp();
    Q_INVOKABLE bool sendDown();
    Q_INVOKABLE bool sendUp();

    // The key codes this build sends (Qt::Key values), for verify logs.
    Q_INVOKABLE int keyEscape() const;
    Q_INVOKABLE int keyReturn() const;
    Q_INVOKABLE int keyTab() const;
    Q_INVOKABLE int keyPageDown() const;
    Q_INVOKABLE int keyPageUp() const;

private:
    QString describe(const QObject *object) const;

    QPointer<QWindow> m_window;
};
