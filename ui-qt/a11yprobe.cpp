#include "a11yprobe.h"

#include <QAccessible>
#include <QAccessibleInterface>
#include <QCoreApplication>
#include <QEventLoop>
#include <QGuiApplication>
#include <QKeyEvent>
#include <QQmlProperty>
#include <QQuickItem>
#include <QQuickWindow>
#include <QVariant>

namespace {

QString roleName(int role)
{
    switch (role) {
    case QAccessible::Button: return QStringLiteral("Button");
    case QAccessible::CheckBox: return QStringLiteral("CheckBox");
    case QAccessible::RadioButton: return QStringLiteral("RadioButton");
    case QAccessible::ComboBox: return QStringLiteral("ComboBox");
    case QAccessible::Slider: return QStringLiteral("Slider");
    case QAccessible::SpinBox: return QStringLiteral("SpinBox");
    case QAccessible::EditableText: return QStringLiteral("EditableText");
    case QAccessible::StaticText: return QStringLiteral("StaticText");
    case QAccessible::List: return QStringLiteral("List");
    case QAccessible::ListItem: return QStringLiteral("ListItem");
    case QAccessible::PageTab: return QStringLiteral("PageTab");
    case QAccessible::PageTabList: return QStringLiteral("PageTabList");
    case QAccessible::Grouping: return QStringLiteral("Grouping");
    case QAccessible::Pane: return QStringLiteral("Pane");
    case QAccessible::Dialog: return QStringLiteral("Dialog");
    case QAccessible::StatusBar: return QStringLiteral("StatusBar");
    case QAccessible::ToolBar: return QStringLiteral("ToolBar");
    case QAccessible::Table: return QStringLiteral("Table");
    case QAccessible::Cell: return QStringLiteral("Cell");
    case QAccessible::ProgressBar: return QStringLiteral("ProgressBar");
    case QAccessible::Indicator: return QStringLiteral("Indicator");
    case QAccessible::Graphic: return QStringLiteral("Graphic");
    case QAccessible::AlertMessage: return QStringLiteral("AlertMessage");
    case QAccessible::ScrollBar: return QStringLiteral("ScrollBar");
    case QAccessible::MenuItem: return QStringLiteral("MenuItem");
    case QAccessible::PopupMenu: return QStringLiteral("PopupMenu");
    case QAccessible::NoRole: return QStringLiteral("NoRole");
    default: break;
    }
    return QStringLiteral("Role%1").arg(role);
}

// QML class names are the file names ("FerrousButton", "QQuickRectangle").
QString classOf(const QObject *object)
{
    if (!object)
        return QStringLiteral("null");
    return QString::fromLatin1(object->metaObject()->className());
}

// Read an attached (or normal) QML property without the accessibility bridge.
QVariant qmlProperty(const QObject *object, const char *name)
{
    if (!object)
        return {};
    QQmlProperty property(const_cast<QObject *>(object), QLatin1String(name));
    if (!property.isValid())
        return {};
    return property.read();
}

} // namespace

A11yProbe::A11yProbe(QObject *parent)
    : QObject(parent)
{
}

QString A11yProbe::describe(const QObject *object) const
{
    if (!object)
        return QStringLiteral("null");

    QString role;
    QString name;

    // The real interface first: this is the object NVDA / UIA walks, so its
    // role and name are the ones that are actually announced.
    if (QAccessibleInterface *iface =
            QAccessible::queryAccessibleInterface(const_cast<QObject *>(object))) {
        role = roleName(int(iface->role()));
        name = iface->text(QAccessible::Name);
    }

    // Fallbacks: the attached QML property, then the control's own text (Qt
    // maps Button/TabButton/CheckBox text to the accessible name).
    if (role.isEmpty() || role == QStringLiteral("NoRole")) {
        const QVariant roleValue = qmlProperty(object, "Accessible.role");
        if (roleValue.isValid())
            role = roleName(roleValue.toInt());
        else if (role.isEmpty())
            role = QStringLiteral("-");
    }
    if (name.isEmpty()) {
        const QVariant attachedName = qmlProperty(object, "Accessible.name");
        if (attachedName.isValid())
            name = attachedName.toString();
    }
    if (name.isEmpty()) {
        const QVariant text = qmlProperty(object, "text");
        if (text.isValid())
            name = text.toString();
    }
    if (name.isEmpty()) {
        const QVariant display = qmlProperty(object, "displayText");
        if (display.isValid())
            name = display.toString();
    }

    const QString objectName = object->objectName();
    return classOf(object)
        + QLatin1Char('|') + (objectName.isEmpty() ? QStringLiteral("-") : objectName)
        + QLatin1Char('|') + (role.isEmpty() ? QStringLiteral("-") : role)
        + QLatin1Char('|') + (name.isEmpty() ? QStringLiteral("-") : name);
}

QStringList A11yProbe::focusOrder(int maxStops) const
{
    QStringList out;
    auto *window = qobject_cast<QQuickWindow *>(m_window.data());
    if (!window || !window->contentItem())
        return out;

    QQuickItem *start = window->contentItem();
    QQuickItem *item = start;
    int index = 0;
    while (index < maxStops) {
        item = item->nextItemInFocusChain();
        if (!item || item == start)
            break;
        out << QStringLiteral("%1|%2").arg(index).arg(describe(item));
        ++index;
    }
    return out;
}

QStringList A11yProbe::unnamedStops(int maxStops) const
{
    QStringList out;
    const QStringList stops = focusOrder(maxStops);
    for (const QString &line : stops) {
        // "index|class|objectName|role|name"
        const QStringList parts = line.split(QLatin1Char('|'));
        if (parts.size() >= 5 && parts.at(4) == QStringLiteral("-"))
            out << line;
    }
    return out;
}

QString A11yProbe::chainSummary(int maxStops) const
{
    return QStringLiteral("stops: %1 | unnamed: %2")
        .arg(focusOrder(maxStops).size())
        .arg(unnamedStops(maxStops).size());
}

QString A11yProbe::describeActive() const
{
    auto *window = qobject_cast<QQuickWindow *>(m_window.data());
    if (!window)
        return QStringLiteral("no window");
    return describe(window->activeFocusItem());
}

QString A11yProbe::describeItem(QObject *item) const
{
    return describe(item);
}

bool A11yProbe::sendKey(int key, int modifiers)
{
    return sendKeyTo(m_window.data(), key, modifiers);
}

bool A11yProbe::sendKeyTo(QObject *windowObject, int key, int modifiers)
{
    auto *window = qobject_cast<QQuickWindow *>(windowObject);
    if (!window || key == 0)
        return false;
    const auto mods = Qt::KeyboardModifiers(modifiers);
    QKeyEvent press(QEvent::KeyPress, key, mods);
    QCoreApplication::sendEvent(window, &press);
    QKeyEvent release(QEvent::KeyRelease, key, mods);
    QCoreApplication::sendEvent(window, &release);
    return press.isAccepted() || release.isAccepted();
}

bool A11yProbe::sendKeyToItem(QObject *itemObject, int key, int modifiers)
{
    auto *item = qobject_cast<QQuickItem *>(itemObject);
    if (!item || !item->window())
        return false;
    QQuickWindow *window = item->window();
    // A floated dock's window may not be the active one after hundreds of run cases; activate it
    // and let the platform deliver the activation before the key, otherwise the key goes to the
    // root window's focus item and the panel never sees it.
    window->requestActivate();
    QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
    return sendKeyTo(window, key, modifiers);
}

bool A11yProbe::sendTab(bool backwards)
{
    return sendKey(int(Qt::Key_Tab), int(backwards ? Qt::ShiftModifier : Qt::NoModifier));
}

bool A11yProbe::sendEscape()
{
    return sendKey(int(Qt::Key_Escape));
}

bool A11yProbe::sendReturn()
{
    return sendKey(int(Qt::Key_Return));
}

bool A11yProbe::sendPageDown()
{
    return sendKey(int(Qt::Key_PageDown));
}

bool A11yProbe::sendPageUp()
{
    return sendKey(int(Qt::Key_PageUp));
}

bool A11yProbe::sendDown()
{
    return sendKey(int(Qt::Key_Down));
}

bool A11yProbe::sendUp()
{
    return sendKey(int(Qt::Key_Up));
}

int A11yProbe::keyEscape() const
{
    return int(Qt::Key_Escape);
}

int A11yProbe::keyReturn() const
{
    return int(Qt::Key_Return);
}

int A11yProbe::keyTab() const
{
    return int(Qt::Key_Tab);
}

int A11yProbe::keyPageDown() const
{
    return int(Qt::Key_PageDown);
}

int A11yProbe::keyPageUp() const
{
    return int(Qt::Key_PageUp);
}
