#include "hotkeysbridge.h"

#include "controlsbridge.h"
#include "enginebridge.h"

#include <QCoreApplication>
#include <QDebug>
#include <QDir>
#include <QEvent>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonParseError>
#include <QKeyEvent>
#include <QSet>
#include <QWindow>

#include <functional>

#include <windows.h>

namespace {

constexpr int kMaxMessage = 800;
constexpr qint64 kRepeatGuardMs = 250;
constexpr quint32 kMaxHotkeyId = 0xBFFF; // RegisterHotKey application range

QString clip(const QString &text)
{
    if (text.size() <= kMaxMessage)
        return text;
    return text.left(kMaxMessage) + QStringLiteral("…");
}

QString compact(const QJsonArray &array)
{
    return QString::fromUtf8(QJsonDocument(array).toJson(QJsonDocument::Compact));
}

QString win32ErrorText(quint32 code)
{
    wchar_t buffer[512];
    const DWORD length = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM
                                            | FORMAT_MESSAGE_IGNORE_INSERTS
                                            | FORMAT_MESSAGE_MAX_WIDTH_MASK,
                                        nullptr, code, 0, buffer, 512, nullptr);
    if (length == 0)
        return QStringLiteral("unknown error");
    return QString::fromWCharArray(buffer, static_cast<int>(length)).trimmed();
}

QString prettifyAction(const QString &id)
{
    QString text = id;
    text.replace(QLatin1Char('_'), QLatin1Char(' '));
    if (!text.isEmpty())
        text[0] = text.at(0).toUpper();
    return text;
}

template <typename Fn>
Fn resolveAs(QLibrary *library, const char *name)
{
    return reinterpret_cast<Fn>(library->resolve(name));
}

QString shortPath(const QString &path)
{
    return QDir::toNativeSeparators(path);
}

} // namespace

HotkeysBridge::HotkeysBridge(EngineBridge *engine, ControlsBridge *controls, QObject *parent)
    : QObject(parent)
    , m_engine(engine)
    , m_controls(controls)
{
    m_clock.start();
    loadLibrary();
    loadActionCatalog();
    if (QCoreApplication::instance() != nullptr) {
        QCoreApplication::instance()->installNativeEventFilter(this);
        // Capture needs application-wide key/mouse delivery: the Settings
        // popup owns focus, but a click anywhere must cancel and every key
        // must reach the capture before a text field or shortcut sees it.
        QCoreApplication::instance()->installEventFilter(this);
    }

    if (m_engine != nullptr) {
        connect(m_engine, &EngineBridge::statusChanged, this, [this]() {
            // The first settings read needs a running engine. Later edits arrive
            // through settings_applied (below); re-reading on every status tick
            // would re-register for unrelated changes.
            if (m_signature.isEmpty() && m_engine->ready())
                loadFromEngine();
        });
        connect(m_engine, &EngineBridge::eventLogged, this,
                [this](const QString &kind, const QString &, bool) {
                    if (kind == QStringLiteral("settings_applied"))
                        loadFromEngine();
                });
    }
}

HotkeysBridge::~HotkeysBridge()
{
    clearRegistrations();
    if (m_hwnd != nullptr && m_reservedVerifyVk != 0)
        UnregisterHotKey(static_cast<HWND>(m_hwnd), m_reservedVerifyId);
    if (QCoreApplication::instance() != nullptr) {
        QCoreApplication::instance()->removeNativeEventFilter(this);
        QCoreApplication::instance()->removeEventFilter(this);
    }
}

bool HotkeysBridge::available() const
{
    return m_abiOk && m_formatFn != nullptr && m_validateFn != nullptr
        && m_conflictsFn != nullptr && m_stringFree != nullptr && m_lastErrorFn != nullptr;
}

int HotkeysBridge::registrationCount() const
{
    int count = 0;
    for (const Binding &binding : m_bindings) {
        if (binding.registered)
            ++count;
    }
    return count;
}

int HotkeysBridge::firstRegisteredId() const
{
    for (const Binding &binding : m_bindings) {
        if (binding.registered)
            return static_cast<int>(binding.id);
    }
    return 0;
}

QVariantList HotkeysBridge::bindings() const
{
    QVariantList out;
    out.reserve(m_bindings.size());
    for (const Binding &binding : m_bindings) {
        QVariantMap row;
        row.insert(QStringLiteral("keys"), binding.keys);
        row.insert(QStringLiteral("canonical"), binding.canonical);
        row.insert(QStringLiteral("action"), binding.actionId);
        row.insert(QStringLiteral("actionLabel"), binding.actionLabel);
        row.insert(QStringLiteral("source"), binding.source);
        row.insert(QStringLiteral("row"), binding.row);
        row.insert(QStringLiteral("status"), binding.status);
        row.insert(QStringLiteral("message"), clip(binding.message));
        row.insert(QStringLiteral("warnings"), binding.warnings);
        row.insert(QStringLiteral("registered"), binding.registered);
        row.insert(QStringLiteral("id"), static_cast<int>(binding.id));
        row.insert(QStringLiteral("registrationError"), clip(binding.registrationError));
        row.insert(QStringLiteral("builtIn"), binding.builtIn);
        row.insert(QStringLiteral("pad"), binding.padId);
        row.insert(QStringLiteral("padMode"), binding.padMode);
        out.append(row);
    }
    return out;
}

QVariantMap HotkeysBridge::bindingAt(int row) const
{
    const QVariantList list = bindings();
    if (row < 0 || row >= list.size())
        return {};
    return list.at(row).toMap();
}

void HotkeysBridge::loadLibrary()
{
    QStringList tried;
    QStringList candidates;

    const QByteArray envPath = qgetenv("FERROUS_HOTKEYS_DLL");
    if (!envPath.isEmpty()) {
        QString path = QString::fromLocal8Bit(envPath);
        if (QFileInfo(path).isDir())
            path = QDir(path).filePath(QStringLiteral("ferrous_hotkeys_ffi.dll"));
        candidates << path;
    }

    const QString appDir = QCoreApplication::applicationDirPath();
    candidates << QDir(appDir).filePath(QStringLiteral("ferrous_hotkeys_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/release/ferrous_hotkeys_ffi.dll"));
    candidates << QDir(appDir).filePath(
        QStringLiteral("../../target/debug/ferrous_hotkeys_ffi.dll"));
    candidates << QDir::current().filePath(
        QStringLiteral("target/release/ferrous_hotkeys_ffi.dll"));

    for (const QString &candidate : candidates) {
        const QString absolute = QFileInfo(candidate).absoluteFilePath();
        tried << shortPath(absolute);
        if (!QFileInfo::exists(absolute))
            continue;
        auto *library = new QLibrary(absolute, this);
        library->setLoadHints(QLibrary::PreventUnloadHint);
        if (!library->load()) {
            qWarning().noquote() << "[hotkeys] QLibrary load failed" << shortPath(absolute)
                                 << library->errorString();
            delete library;
            continue;
        }
        m_library = library;
        m_libraryPath = absolute;
        break;
    }

    if (m_library == nullptr) {
        m_detail = QStringLiteral("ferrous_hotkeys_ffi.dll not found. Tried:\n  %1\n"
                                  "Build it with: cargo build --release -p ferrous-hotkeys-ffi")
                       .arg(tried.join(QStringLiteral("\n  ")));
        qWarning().noquote() << "[hotkeys] library not found; global hotkeys disabled";
        return;
    }

    m_abiVersionFn = resolveAs<AbiVersionFn>(m_library, "ferrous_hotkeys_abi_version");
    m_versionStringFn = resolveAs<VersionStringFn>(m_library, "ferrous_hotkeys_version_string");
    m_lastErrorFn = resolveAs<LastErrorFn>(m_library, "ferrous_hotkeys_last_error");
    m_stringFree = resolveAs<StringFreeFn>(m_library, "ferrous_hotkeys_string_free");
    m_actionsFn = resolveAs<ActionsJsonFn>(m_library, "ferrous_hotkeys_actions_json");
    m_formatFn = resolveAs<FormatFn>(m_library, "ferrous_hotkeys_format");
    m_validateFn = resolveAs<ValidateFn>(m_library, "ferrous_hotkeys_validate");
    m_conflictsFn = resolveAs<ConflictsFn>(m_library, "ferrous_hotkeys_conflicts_json");
    m_matchFn = resolveAs<MatchFn>(m_library, "ferrous_hotkeys_match");
    m_defaultsFn = resolveAs<DefaultsFn>(m_library, "ferrous_hotkeys_defaults_json");

    if (m_abiVersionFn == nullptr || m_lastErrorFn == nullptr || m_stringFree == nullptr) {
        m_detail = QStringLiteral("Hotkey DLL is missing the meta entry points: %1")
                       .arg(shortPath(m_libraryPath));
        qWarning().noquote() << "[hotkeys]" << m_detail;
        return;
    }

    const quint32 abi = m_abiVersionFn();
    m_abiVersionText = QStringLiteral("0x%1").arg(abi, 8, 16, QLatin1Char('0'));
    if (abi != FERROUS_HOTKEYS_ABI_VERSION) {
        m_detail = QStringLiteral("Hotkey ABI mismatch: DLL 0x%1, shell 0x%2")
                       .arg(abi, 8, 16, QLatin1Char('0'))
                       .arg(FERROUS_HOTKEYS_ABI_VERSION, 8, 16, QLatin1Char('0'));
        qWarning().noquote() << "[hotkeys]" << m_detail;
        return;
    }

    QStringList missing;
    if (m_formatFn == nullptr)
        missing << QStringLiteral("format");
    if (m_validateFn == nullptr)
        missing << QStringLiteral("validate");
    if (m_conflictsFn == nullptr)
        missing << QStringLiteral("conflicts_json");
    if (!missing.isEmpty()) {
        m_detail = QStringLiteral("Hotkey DLL is missing entry points: %1")
                       .arg(missing.join(QStringLiteral(", ")));
        qWarning().noquote() << "[hotkeys]" << m_detail;
        return;
    }

    m_abiOk = true;
    m_versionString =
        m_versionStringFn != nullptr ? QString::fromUtf8(m_versionStringFn())
                                     : QStringLiteral("unknown");
    qInfo().noquote() << "[hotkeys] loaded" << shortPath(m_libraryPath) << "| ABI"
                      << m_abiVersionText << "|" << m_versionString;
}

void HotkeysBridge::loadActionCatalog()
{
    if (m_actionsFn == nullptr || m_stringFree == nullptr)
        return;
    char *raw = nullptr;
    const qint32 code = m_actionsFn(&raw);
    if (code != FERROUS_HOTKEYS_OK || raw == nullptr) {
        if (raw != nullptr)
            m_stringFree(raw);
        qWarning().noquote() << "[hotkeys] action catalog failed:"
                             << (m_lastErrorFn != nullptr
                                     ? QString::fromUtf8(m_lastErrorFn())
                                     : QString::number(code));
        return;
    }
    const QByteArray bytes(raw);
    m_stringFree(raw);

    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &error);
    if (error.error != QJsonParseError::NoError || !document.isObject())
        return;
    const QJsonArray actions = document.object().value(QStringLiteral("actions")).toArray();
    m_actionCatalog = actions;
    for (const QJsonValue &value : actions) {
        const QJsonObject action = value.toObject();
        const QString id = action.value(QStringLiteral("id")).toString();
        if (id.isEmpty())
            continue;
        m_actionLabels.insert(id, action.value(QStringLiteral("label")).toString());
        const QJsonArray params = action.value(QStringLiteral("params")).toArray();
        if (!params.isEmpty())
            m_actionParams.insert(
                id, params.at(0).toObject().value(QStringLiteral("name")).toString());
    }
}

QString HotkeysBridge::takeLastError() const
{
    if (m_lastErrorFn == nullptr)
        return QString();
    const char *message = m_lastErrorFn();
    return message != nullptr ? QString::fromUtf8(message) : QString();
}

void HotkeysBridge::setLastError(const QString &error)
{
    m_lastError = clip(error);
}

quint32 HotkeysBridge::modifiersFor(const QJsonArray &modifiers, bool *ok)
{
    quint32 flags = 0;
    *ok = true;
    for (const QJsonValue &value : modifiers) {
        const QString name = value.toString().trimmed().toLower();
        if (name == QLatin1String("ctrl") || name == QLatin1String("control"))
            flags |= MOD_CONTROL;
        else if (name == QLatin1String("shift"))
            flags |= MOD_SHIFT;
        else if (name == QLatin1String("alt"))
            flags |= MOD_ALT;
        else if (name == QLatin1String("meta") || name == QLatin1String("win"))
            flags |= MOD_WIN;
        else
            *ok = false;
    }
    return flags;
}

quint32 HotkeysBridge::virtualKeyFor(const QString &key)
{
    const QString name = key.trimmed().toLower();
    if (name.size() == 1) {
        const QChar c = name.at(0);
        if (c >= QLatin1Char('a') && c <= QLatin1Char('z'))
            return static_cast<quint32>('A' + (c.unicode() - QLatin1Char('a').unicode()));
        if (c >= QLatin1Char('0') && c <= QLatin1Char('9'))
            return static_cast<quint32>('0' + (c.unicode() - QLatin1Char('0').unicode()));
    }

    if (name.startsWith(QLatin1Char('f')) && name.size() <= 3) {
        bool ok = false;
        const int number = name.mid(1).toInt(&ok);
        if (ok && number >= 1 && number <= 24)
            return static_cast<quint32>(VK_F1 + (number - 1));
    }
    if (name.startsWith(QLatin1String("numpad")) && name.size() == 7) {
        const QChar c = name.at(6);
        if (c >= QLatin1Char('0') && c <= QLatin1Char('9'))
            return static_cast<quint32>(VK_NUMPAD0 + (c.unicode() - QLatin1Char('0').unicode()));
    }

    static const QHash<QString, quint32> table = {
        { QStringLiteral("space"), VK_SPACE },
        { QStringLiteral("enter"), VK_RETURN },
        { QStringLiteral("return"), VK_RETURN },
        { QStringLiteral("escape"), VK_ESCAPE },
        { QStringLiteral("esc"), VK_ESCAPE },
        { QStringLiteral("tab"), VK_TAB },
        { QStringLiteral("backspace"), VK_BACK },
        { QStringLiteral("delete"), VK_DELETE },
        { QStringLiteral("insert"), VK_INSERT },
        { QStringLiteral("home"), VK_HOME },
        { QStringLiteral("end"), VK_END },
        { QStringLiteral("pageup"), VK_PRIOR },
        { QStringLiteral("pagedown"), VK_NEXT },
        { QStringLiteral("arrowup"), VK_UP },
        { QStringLiteral("arrowdown"), VK_DOWN },
        { QStringLiteral("arrowleft"), VK_LEFT },
        { QStringLiteral("arrowright"), VK_RIGHT },
        { QStringLiteral("capslock"), VK_CAPITAL },
        { QStringLiteral("numlock"), VK_NUMLOCK },
        { QStringLiteral("scrolllock"), VK_SCROLL },
        { QStringLiteral("printscreen"), VK_SNAPSHOT },
        { QStringLiteral("pause"), VK_PAUSE },
        { QStringLiteral("contextmenu"), VK_APPS },
        { QStringLiteral("backquote"), VK_OEM_3 },
        { QStringLiteral("minus"), VK_OEM_MINUS },
        { QStringLiteral("equal"), VK_OEM_PLUS },
        { QStringLiteral("bracketleft"), VK_OEM_4 },
        { QStringLiteral("bracketright"), VK_OEM_6 },
        { QStringLiteral("backslash"), VK_OEM_5 },
        { QStringLiteral("semicolon"), VK_OEM_1 },
        { QStringLiteral("quote"), VK_OEM_7 },
        { QStringLiteral("comma"), VK_OEM_COMMA },
        { QStringLiteral("period"), VK_OEM_PERIOD },
        { QStringLiteral("slash"), VK_OEM_2 },
        { QStringLiteral("intlbackslash"), VK_OEM_102 },
        { QStringLiteral("numpadadd"), VK_ADD },
        { QStringLiteral("numpadsubtract"), VK_SUBTRACT },
        { QStringLiteral("numpadmultiply"), VK_MULTIPLY },
        { QStringLiteral("numpaddivide"), VK_DIVIDE },
        { QStringLiteral("numpaddecimal"), VK_DECIMAL },
        { QStringLiteral("numpadenter"), VK_RETURN },
        { QStringLiteral("numpadequal"), VK_OEM_NEC_EQUAL },
        { QStringLiteral("mediaplaypause"), VK_MEDIA_PLAY_PAUSE },
        { QStringLiteral("mediastop"), VK_MEDIA_STOP },
        { QStringLiteral("mediatracknext"), VK_MEDIA_NEXT_TRACK },
        { QStringLiteral("mediatrackprevious"), VK_MEDIA_PREV_TRACK },
        { QStringLiteral("audiovolumeup"), VK_VOLUME_UP },
        { QStringLiteral("audiovolumedown"), VK_VOLUME_DOWN },
        { QStringLiteral("audiovolumemute"), VK_VOLUME_MUTE },
        { QStringLiteral("browserback"), VK_BROWSER_BACK },
        { QStringLiteral("browserforward"), VK_BROWSER_FORWARD },
        { QStringLiteral("browserrefresh"), VK_BROWSER_REFRESH },
        { QStringLiteral("browserhome"), VK_BROWSER_HOME },
        { QStringLiteral("browserfavorites"), VK_BROWSER_FAVORITES },
        { QStringLiteral("browsersearch"), VK_BROWSER_SEARCH },
        { QStringLiteral("launchmail"), VK_LAUNCH_MAIL },
        { QStringLiteral("launchmediaselect"), VK_LAUNCH_MEDIA_SELECT },
        { QStringLiteral("launchapp1"), VK_LAUNCH_APP1 },
        { QStringLiteral("launchapp2"), VK_LAUNCH_APP2 },
        { QStringLiteral("sleep"), VK_SLEEP },
    };
    return table.value(name, 0);
}

HotkeysBridge::Chord HotkeysBridge::parseChord(const QString &text) const
{
    Chord chord;
    if (m_formatFn == nullptr || m_stringFree == nullptr || m_lastErrorFn == nullptr) {
        chord.error = QStringLiteral("hotkeys FFI unavailable");
        return chord;
    }

    char *raw = nullptr;
    const qint32 code = m_formatFn(text.trimmed().toUtf8().constData(), &raw);
    if (code != FERROUS_HOTKEYS_OK || raw == nullptr) {
        chord.error = takeLastError();
        if (chord.error.isEmpty())
            chord.error = QStringLiteral("chord format failed (%1)").arg(code);
        if (raw != nullptr)
            m_stringFree(raw);
        return chord;
    }

    const QByteArray bytes(raw);
    m_stringFree(raw);

    QJsonParseError error{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &error);
    if (error.error != QJsonParseError::NoError || !document.isObject()) {
        chord.error = QStringLiteral("chord format returned invalid JSON: %1")
                          .arg(error.errorString());
        return chord;
    }
    const QJsonObject object = document.object();
    chord.canonical = object.value(QStringLiteral("canonical")).toString();
    chord.modifiers = object.value(QStringLiteral("modifiers")).toArray();
    chord.key = object.value(QStringLiteral("key")).toString();

    bool modifiersOk = false;
    chord.winModifiers = modifiersFor(chord.modifiers, &modifiersOk);
    if (!modifiersOk) {
        chord.error = QStringLiteral("unrecognised modifier in '%1'").arg(chord.canonical);
        return chord;
    }
    chord.vk = virtualKeyFor(chord.key);
    if (chord.vk == 0) {
        chord.error = QStringLiteral("key '%1' has no Windows virtual-key mapping in this shell")
                          .arg(chord.key);
        return chord;
    }
    chord.ok = true;
    return chord;
}

bool HotkeysBridge::validateChord(const QString &text, QJsonObject *normalized,
                                  QJsonArray *errors, QJsonArray *warnings,
                                  QString *error) const
{
    if (m_validateFn == nullptr || m_stringFree == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("hotkeys FFI unavailable");
        return false;
    }

    char *raw = nullptr;
    const qint32 code = m_validateFn(text.toUtf8().constData(), &raw);
    if (code != FERROUS_HOTKEYS_OK || raw == nullptr) {
        if (error != nullptr) {
            *error = takeLastError();
            if (error->isEmpty())
                *error = QStringLiteral("chord validation failed (%1)").arg(code);
        }
        if (raw != nullptr)
            m_stringFree(raw);
        return false;
    }

    const QByteArray bytes(raw);
    m_stringFree(raw);

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(bytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        if (error != nullptr)
            *error = QStringLiteral("chord validation returned invalid JSON: %1")
                         .arg(parseError.errorString());
        return false;
    }
    const QJsonObject object = document.object();
    if (normalized != nullptr) {
        *normalized = object.value(QStringLiteral("normalized")).toObject();
    }
    if (errors != nullptr)
        *errors = object.value(QStringLiteral("errors")).toArray();
    if (warnings != nullptr)
        *warnings = object.value(QStringLiteral("warnings")).toArray();
    return true;
}

// Qt key -> the crate's key name (the W3C-style name lower-cased). `keypad`
// comes from Qt::KeypadModifier, which Qt adds to every numpad key press and
// which QKeySequence::toString() drops; capturing from the event is why the
// numpad survives here. Returns false for keys this shell cannot register
// (F25..F35, media keys outside the table, dead keys).
QString HotkeysBridge::qtKeyName(int key, bool keypad, bool *ok)
{
    if (ok != nullptr)
        *ok = true;

    if (key >= Qt::Key_A && key <= Qt::Key_Z)
        return QString(QChar(QLatin1Char('a' + (key - Qt::Key_A))));
    if (key >= Qt::Key_F1 && key <= Qt::Key_F24)
        return QStringLiteral("f") + QString::number(key - Qt::Key_F1 + 1);

    if (keypad) {
        if (key >= Qt::Key_0 && key <= Qt::Key_9)
            return QStringLiteral("numpad")
                + QChar(QLatin1Char('0' + (key - Qt::Key_0)));
        switch (key) {
        case Qt::Key_Plus: return QStringLiteral("numpadadd");
        case Qt::Key_Minus: return QStringLiteral("numpadsubtract");
        case Qt::Key_Asterisk: return QStringLiteral("numpadmultiply");
        case Qt::Key_Slash: return QStringLiteral("numpaddivide");
        case Qt::Key_Period:
        case Qt::Key_Comma:
        case Qt::Key_Delete: return QStringLiteral("numpaddecimal");
        case Qt::Key_Enter:
        case Qt::Key_Return: return QStringLiteral("numpadenter");
        case Qt::Key_Equal: return QStringLiteral("numpadequal");
        default: break;
        }
    } else {
        if (key >= Qt::Key_0 && key <= Qt::Key_9)
            return QString(QChar(QLatin1Char('0' + (key - Qt::Key_0))));
    }

    // Shifted punctuation: Qt reports the character produced by the layout, so
    // Shift+; arrives as Key_Colon. Map it back to the physical key and keep
    // Shift in the chord, which is exactly what RegisterHotKey will register.
    static const QHash<int, QString> table = {
        { Qt::Key_Space, QStringLiteral("space") },
        { Qt::Key_Tab, QStringLiteral("tab") },
        { Qt::Key_Backspace, QStringLiteral("backspace") },
        { Qt::Key_Escape, QStringLiteral("escape") },
        { Qt::Key_Return, QStringLiteral("enter") },
        { Qt::Key_Enter, QStringLiteral("enter") },
        { Qt::Key_Delete, QStringLiteral("delete") },
        { Qt::Key_Insert, QStringLiteral("insert") },
        { Qt::Key_Home, QStringLiteral("home") },
        { Qt::Key_End, QStringLiteral("end") },
        { Qt::Key_PageUp, QStringLiteral("pageup") },
        { Qt::Key_PageDown, QStringLiteral("pagedown") },
        { Qt::Key_Up, QStringLiteral("arrowup") },
        { Qt::Key_Down, QStringLiteral("arrowdown") },
        { Qt::Key_Left, QStringLiteral("arrowleft") },
        { Qt::Key_Right, QStringLiteral("arrowright") },
        { Qt::Key_CapsLock, QStringLiteral("capslock") },
        { Qt::Key_NumLock, QStringLiteral("numlock") },
        { Qt::Key_ScrollLock, QStringLiteral("scrolllock") },
        { Qt::Key_Print, QStringLiteral("printscreen") },
        { Qt::Key_SysReq, QStringLiteral("printscreen") },
        { Qt::Key_Pause, QStringLiteral("pause") },
        { Qt::Key_Menu, QStringLiteral("contextmenu") },
        { Qt::Key_QuoteLeft, QStringLiteral("backquote") },
        { Qt::Key_AsciiTilde, QStringLiteral("backquote") },
        { Qt::Key_Minus, QStringLiteral("minus") },
        { Qt::Key_Underscore, QStringLiteral("minus") },
        { Qt::Key_Equal, QStringLiteral("equal") },
        { Qt::Key_Plus, QStringLiteral("equal") },
        { Qt::Key_BracketLeft, QStringLiteral("bracketleft") },
        { Qt::Key_BraceLeft, QStringLiteral("bracketleft") },
        { Qt::Key_BracketRight, QStringLiteral("bracketright") },
        { Qt::Key_BraceRight, QStringLiteral("bracketright") },
        { Qt::Key_Backslash, QStringLiteral("backslash") },
        { Qt::Key_Bar, QStringLiteral("backslash") },
        { Qt::Key_Semicolon, QStringLiteral("semicolon") },
        { Qt::Key_Colon, QStringLiteral("semicolon") },
        { Qt::Key_Apostrophe, QStringLiteral("quote") },
        { Qt::Key_QuoteDbl, QStringLiteral("quote") },
        { Qt::Key_Comma, QStringLiteral("comma") },
        { Qt::Key_Less, QStringLiteral("comma") },
        { Qt::Key_Period, QStringLiteral("period") },
        { Qt::Key_Greater, QStringLiteral("period") },
        { Qt::Key_Slash, QStringLiteral("slash") },
        { Qt::Key_Question, QStringLiteral("slash") },
        { Qt::Key_1, QStringLiteral("1") },
        { Qt::Key_Exclam, QStringLiteral("1") },
        { Qt::Key_2, QStringLiteral("2") },
        { Qt::Key_At, QStringLiteral("2") },
        { Qt::Key_3, QStringLiteral("3") },
        { Qt::Key_NumberSign, QStringLiteral("3") },
        { Qt::Key_4, QStringLiteral("4") },
        { Qt::Key_Dollar, QStringLiteral("4") },
        { Qt::Key_5, QStringLiteral("5") },
        { Qt::Key_Percent, QStringLiteral("5") },
        { Qt::Key_6, QStringLiteral("6") },
        { Qt::Key_AsciiCircum, QStringLiteral("6") },
        { Qt::Key_7, QStringLiteral("7") },
        { Qt::Key_Ampersand, QStringLiteral("7") },
        { Qt::Key_8, QStringLiteral("8") },
        { Qt::Key_Asterisk, QStringLiteral("8") },
        { Qt::Key_9, QStringLiteral("9") },
        { Qt::Key_ParenLeft, QStringLiteral("9") },
        { Qt::Key_0, QStringLiteral("0") },
        { Qt::Key_ParenRight, QStringLiteral("0") },
        { Qt::Key_MediaPlay, QStringLiteral("mediaplaypause") },
        { Qt::Key_MediaTogglePlayPause, QStringLiteral("mediaplaypause") },
        { Qt::Key_MediaStop, QStringLiteral("mediastop") },
        { Qt::Key_MediaNext, QStringLiteral("mediatracknext") },
        { Qt::Key_MediaPrevious, QStringLiteral("mediatrackprevious") },
        { Qt::Key_VolumeUp, QStringLiteral("audiovolumeup") },
        { Qt::Key_VolumeDown, QStringLiteral("audiovolumedown") },
        { Qt::Key_VolumeMute, QStringLiteral("audiovolumemute") },
        { Qt::Key_Back, QStringLiteral("browserback") },
        { Qt::Key_Forward, QStringLiteral("browserforward") },
        { Qt::Key_Refresh, QStringLiteral("browserrefresh") },
        { Qt::Key_HomePage, QStringLiteral("browserhome") },
        { Qt::Key_Favorites, QStringLiteral("browserfavorites") },
        { Qt::Key_Search, QStringLiteral("browsersearch") },
        { Qt::Key_LaunchMail, QStringLiteral("launchmail") },
        { Qt::Key_LaunchMedia, QStringLiteral("launchmediaselect") },
    };
    const auto it = table.constFind(key);
    if (it == table.constEnd()) {
        if (ok != nullptr)
            *ok = false;
        return QString();
    }
    return it.value();
}

QString HotkeysBridge::joinIssues(const QJsonArray &issues)
{
    QStringList messages;
    for (const QJsonValue &value : issues) {
        const QString text = value.toObject().value(QStringLiteral("message")).toString();
        if (!text.isEmpty())
            messages << text;
    }
    return messages.join(QStringLiteral("; "));
}

HotkeysBridge::CaptureDecision HotkeysBridge::decideCapture(int row, const QString &hotkeysJson,
                                                             int key, int modifiers) const
{
    CaptureDecision decision;

    // Escape is the cancel key, never a binding (the crate would accept it as
    // a bare key, but a capture field that cannot be left is worse).
    if (key == Qt::Key_Escape) {
        decision.outcome = CaptureDecision::Cancel;
        return decision;
    }
    // A modifier on its own is not a chord. Wait for the real key.
    if (key == Qt::Key_Control || key == Qt::Key_Shift || key == Qt::Key_Alt
        || key == Qt::Key_AltGr || key == Qt::Key_Meta) {
        decision.outcome = CaptureDecision::Ignore;
        return decision;
    }
    if (key == 0 || key == Qt::Key_unknown) {
        decision.outcome = CaptureDecision::Ignore;
        return decision;
    }

    const bool keypad = (modifiers & Qt::KeypadModifier) != 0;
    bool known = false;
    const QString keyName = qtKeyName(key, keypad, &known);
    if (!known || keyName.isEmpty()) {
        decision.outcome = CaptureDecision::Reject;
        decision.message = QStringLiteral(
            "This key cannot be registered as a global hotkey in this shell. "
            "Pick a letter, digit, F1-F24, numpad, navigation, media or punctuation key.");
        return decision;
    }

    QStringList parts;
    if ((modifiers & Qt::ControlModifier) != 0)
        parts << QStringLiteral("Ctrl");
    if ((modifiers & Qt::ShiftModifier) != 0)
        parts << QStringLiteral("Shift");
    if ((modifiers & Qt::AltModifier) != 0)
        parts << QStringLiteral("Alt");
    if ((modifiers & Qt::MetaModifier) != 0)
        parts << QStringLiteral("Meta");
    parts << keyName;

    return resolveChordText(row, hotkeysJson, parts.join(QLatin1Char('+')));
}

HotkeysBridge::CaptureDecision HotkeysBridge::resolveChordText(int row,
                                                               const QString &hotkeysJson,
                                                               const QString &text) const
{
    CaptureDecision decision;
    if (text.trimmed().isEmpty()) {
        decision.outcome = CaptureDecision::Ignore;
        return decision;
    }

    // format (via parseChord) gives the canonical text; parseChord also proves
    // this shell has a Windows virtual-key mapping for the key.
    const Chord parsed = parseChord(text);
    if (!parsed.ok) {
        decision.outcome = CaptureDecision::Reject;
        decision.message = parsed.error;
        return decision;
    }
    decision.canonical = parsed.canonical;

    QJsonObject normalized;
    QJsonArray errors;
    QJsonArray warnings;
    QString validationError;
    if (!validateChord(parsed.canonical, &normalized, &errors, &warnings, &validationError)) {
        decision.outcome = CaptureDecision::Reject;
        decision.message = validationError;
        return decision;
    }
    if (!errors.isEmpty()) {
        decision.outcome = CaptureDecision::Reject;
        decision.message = joinIssues(errors);
        return decision;
    }
    decision.warnings = warnings;

    // Conflict check against the candidate list, through the same crate call
    // the registration panel uses. The row's keys are replaced with the
    // candidate chord so a chord another row already holds is refused before
    // it is ever stored (or registered).
    if (m_conflictsFn != nullptr && m_stringFree != nullptr) {
        QJsonArray candidate;
        const QJsonDocument document = QJsonDocument::fromJson(hotkeysJson.toUtf8());
        if (document.isArray()) {
            candidate = document.array();
        } else if (!m_bindingsJson.isEmpty()) {
            candidate = QJsonDocument::fromJson(m_bindingsJson.toUtf8()).array();
        }

        if (row >= 0) {
            QJsonObject object;
            if (row < candidate.size())
                object = candidate.at(row).toObject();
            object.insert(QStringLiteral("keys"), parsed.canonical);
            if (row < candidate.size()) {
                candidate.replace(row, object);
            } else {
                while (candidate.size() < row)
                    candidate.append(QJsonObject());
                candidate.append(object);
            }
        }

        const QString candidateJson = compact(candidate);
        char *raw = nullptr;
        const qint32 code = m_conflictsFn(candidateJson.toUtf8().constData(),
                                          m_padsJson.toUtf8().constData(), &raw);
        if (code != FERROUS_HOTKEYS_OK || raw == nullptr) {
            // The check itself failed: refuse rather than store an unchecked
            // chord. `conflicts_json` is a pure function, so this is a real
            // FFI/JSON failure, not a user mistake.
            decision.outcome = CaptureDecision::Reject;
            decision.message = QStringLiteral("conflict check failed: %1")
                                   .arg(takeLastError());
            if (raw != nullptr)
                m_stringFree(raw);
            return decision;
        }

        const QJsonObject report =
            QJsonDocument::fromJson(QByteArray(raw)).object();
        m_stringFree(raw);
        decision.conflictsJson = QString::fromUtf8(
            QJsonDocument(report).toJson(QJsonDocument::Compact));

        QStringList conflicts;
        const QJsonArray problems = report.value(QStringLiteral("problems")).toArray();
        for (const QJsonValue &value : problems) {
            const QJsonObject problem = value.toObject();
            const QString severity = problem.value(QStringLiteral("severity")).toString();
            bool mentionsRow = false;
            if (row < 0) {
                // No row to look for: a check-only call is about this chord.
                mentionsRow = problem.value(QStringLiteral("chord")).toString()
                    == parsed.canonical;
            }
            const QJsonArray problemRows = problem.value(QStringLiteral("rows")).toArray();
            for (const QJsonValue &rowValue : problemRows) {
                const QJsonObject problemRow = rowValue.toObject();
                if (problemRow.value(QStringLiteral("source")).toString()
                        == QLatin1String("hotkeys")
                    && problemRow.value(QStringLiteral("index")).toInt(-1) == row) {
                    mentionsRow = true;
                    break;
                }
            }
            if (!mentionsRow)
                continue;
            const QString message = problem.value(QStringLiteral("message")).toString();
            if (severity == QLatin1String("error")) {
                if (!message.isEmpty())
                    conflicts << message;
            } else if (!message.isEmpty()) {
                decision.warnings.append(problem);
            }
        }

        // `rows[].status` is the crate's per-row verdict. A row that is an
        // error here must not be stored even if no problem mentioned it.
        if (conflicts.isEmpty()) {
            for (const QJsonValue &value : report.value(QStringLiteral("rows")).toArray()) {
                const QJsonObject reportRow = value.toObject();
                if (reportRow.value(QStringLiteral("source")).toString()
                        == QLatin1String("hotkeys")
                    && reportRow.value(QStringLiteral("index")).toInt(-1) == row
                    && reportRow.value(QStringLiteral("status")).toString()
                        == QLatin1String("error")) {
                    conflicts << QStringLiteral("the chord conflicts with another binding");
                }
            }
        }

        if (!conflicts.isEmpty()) {
            decision.outcome = CaptureDecision::Reject;
            decision.message = conflicts.join(QStringLiteral("; "));
            return decision;
        }
    }

    decision.outcome = CaptureDecision::Accept;
    return decision;
}

QVariantMap HotkeysBridge::decisionMap(const CaptureDecision &decision)
{
    QVariantMap out;
    switch (decision.outcome) {
    case CaptureDecision::Ignore: out.insert(QStringLiteral("outcome"), QStringLiteral("ignore")); break;
    case CaptureDecision::Cancel: out.insert(QStringLiteral("outcome"), QStringLiteral("cancel")); break;
    case CaptureDecision::Reject: out.insert(QStringLiteral("outcome"), QStringLiteral("reject")); break;
    case CaptureDecision::Accept: out.insert(QStringLiteral("outcome"), QStringLiteral("accept")); break;
    }
    out.insert(QStringLiteral("ok"), decision.outcome == CaptureDecision::Accept);
    out.insert(QStringLiteral("canonical"), decision.canonical);
    out.insert(QStringLiteral("message"), decision.message);
    QStringList warnings;
    for (const QJsonValue &value : decision.warnings) {
        const QString text = value.toObject().value(QStringLiteral("message")).toString();
        if (!text.isEmpty())
            warnings << text;
    }
    out.insert(QStringLiteral("warnings"), warnings);
    out.insert(QStringLiteral("warning"), warnings.join(QStringLiteral("; ")));
    out.insert(QStringLiteral("conflictsJson"), decision.conflictsJson);
    return out;
}

QVariantMap HotkeysBridge::handleCaptureKey(int key, int modifiers)
{
    if (!m_capturing)
        return {};

    const int row = m_captureRow;
    const CaptureDecision decision = decideCapture(row, m_captureHotkeysJson, key, modifiers);
    QVariantMap out = decisionMap(decision);
    out.insert(QStringLiteral("row"), row);

    if (decision.outcome == CaptureDecision::Ignore)
        return out;

    if (decision.outcome == CaptureDecision::Reject) {
        qInfo().noquote() << "[hotkeys] capture rejected row=" << row << "|"
                          << decision.message;
        emit captureRejected(row, decision.message);
        return out;
    }

    m_capturing = false;
    m_captureRow = -1;
    m_captureHotkeysJson.clear();

    if (decision.outcome == CaptureDecision::Cancel) {
        qInfo().noquote() << "[hotkeys] capture cancelled row=" << row;
        emit captureCancelled(row);
    } else {
        qInfo().noquote() << "[hotkeys] captured row=" << row << "|"
                          << decision.canonical;
        emit chordCaptured(row, decision.canonical);
    }
    emit captureChanged();
    return out;
}

void HotkeysBridge::beginCapture(int row, const QString &hotkeysJson)
{
    if (!available()) {
        setLastError(QStringLiteral("hotkey FFI unavailable; chord capture is disabled"));
        emit statusChanged();
        return;
    }
    if (m_capturing)
        cancelCapture();
    m_captureRow = row;
    m_captureHotkeysJson = hotkeysJson;
    m_capturing = true;
    qInfo().noquote() << "[hotkeys] capture begin row=" << row;
    emit captureChanged();
}

void HotkeysBridge::cancelCapture()
{
    if (!m_capturing)
        return;
    const int row = m_captureRow;
    m_capturing = false;
    m_captureRow = -1;
    m_captureHotkeysJson.clear();
    qInfo().noquote() << "[hotkeys] capture cancelled row=" << row;
    emit captureCancelled(row);
    emit captureChanged();
}

QVariantMap HotkeysBridge::captureKeyForVerify(int key, int modifiers)
{
    if (!m_verifyMode) {
        qWarning().noquote() << "[hotkeys] captureKeyForVerify ignored outside verify mode";
        return {};
    }
    return handleCaptureKey(key, modifiers);
}

QVariantMap HotkeysBridge::resolveChord(const QString &chord, const QString &hotkeysJson,
                                        int row) const
{
    return decisionMap(resolveChordText(row, hotkeysJson, chord));
}

QVariantList HotkeysBridge::hotkeyActions() const
{
    QVariantList out;
    out.reserve(m_actionCatalog.size());
    for (const QJsonValue &value : m_actionCatalog)
        out.append(value.toObject().toVariantMap());
    return out;
}

QString HotkeysBridge::hotkeyActionLabel(const QString &actionId) const
{
    return m_actionLabels.value(actionId, prettifyAction(actionId));
}

QString HotkeysBridge::hotkeysWithKeys(const QString &hotkeysJson, int row,
                                       const QString &keys) const
{
    const QJsonDocument document = QJsonDocument::fromJson(hotkeysJson.toUtf8());
    if (!document.isArray())
        return QString();
    QJsonArray rows = document.array();
    if (row < 0 || row >= rows.size())
        return QString();
    QJsonObject object = rows.at(row).toObject();
    object.insert(QStringLiteral("keys"), keys);
    rows.replace(row, object);
    return compact(rows);
}

QString HotkeysBridge::hotkeysWithoutRow(const QString &hotkeysJson, int row) const
{
    const QJsonDocument document = QJsonDocument::fromJson(hotkeysJson.toUtf8());
    if (!document.isArray())
        return QString();
    QJsonArray rows = document.array();
    if (row < 0 || row >= rows.size())
        return QString();
    rows.removeAt(row);
    return compact(rows);
}

QString HotkeysBridge::hotkeysWithRow(const QString &hotkeysJson, const QString &actionJson,
                                      const QString &keys) const
{
    const QJsonDocument document = QJsonDocument::fromJson(hotkeysJson.toUtf8());
    if (!document.isArray())
        return QString();
    const QJsonDocument actionDocument = QJsonDocument::fromJson(actionJson.toUtf8());
    if (!actionDocument.isObject())
        return QString();

    QJsonObject object = actionDocument.object();
    if (object.value(QStringLiteral("action")).toString().isEmpty())
        return QString();
    object.insert(QStringLiteral("keys"), keys);
    QJsonArray rows = document.array();
    rows.append(object);
    return compact(rows);
}

bool HotkeysBridge::eventFilter(QObject *watched, QEvent *event)
{
    Q_UNUSED(watched)
    if (!m_capturing || event == nullptr)
        return false;

    switch (event->type()) {
    case QEvent::ShortcutOverride:
        // Swallow the shortcut decision while capturing; the KeyPress below is
        // where the chord is actually read (handling both would process it
        // twice).
        return true;
    case QEvent::KeyPress: {
        const auto *keyEvent = static_cast<QKeyEvent *>(event);
        if (keyEvent->isAutoRepeat())
            return true;
        // The event is always swallowed while capturing so a chord never types
        // into a field or activates a focused button.
        handleCaptureKey(keyEvent->key(), static_cast<int>(keyEvent->modifiers()));
        return true;
    }
    case QEvent::MouseButtonPress:
        // Clicking anywhere (including another row's Record button) cancels;
        // the click itself is still delivered so the new target works.
        cancelCapture();
        return false;
    case QEvent::ApplicationDeactivate:
    case QEvent::WindowDeactivate:
        cancelCapture();
        return false;
    default:
        break;
    }
    return false;
}


void HotkeysBridge::setWindow(QWindow *window)
{
    void *hwnd = window != nullptr ? reinterpret_cast<void *>(window->winId()) : nullptr;
    m_window = window;
    if (hwnd == m_hwnd)
        return;
    m_hwnd = hwnd;
    m_registeredForWindow = false;
    if (m_hwnd != nullptr && !m_signature.isEmpty() && !m_bindings.isEmpty())
        applyRegistrations();
}

void HotkeysBridge::setDefaultsEnabled(bool enabled)
{
    if (m_defaultsEnabled == enabled)
        return;
    m_defaultsEnabled = enabled;
    // Force the next load to re-register even when the settings text is the
    // same (the built-in default is not part of that text).
    m_signature.clear();
    m_registeredForWindow = false;
}

bool HotkeysBridge::loadFromEngine()
{
    if (m_engine == nullptr || !m_engine->ready()) {
        setLastError(QStringLiteral("engine not ready; hotkeys not loaded"));
        return false;
    }
    const QString settings = m_engine->settingsJson();
    if (settings.isEmpty()) {
        setLastError(QStringLiteral("ferrous_engine_settings_json returned no document"));
        return false;
    }
    return loadSettings(settings);
}

bool HotkeysBridge::loadSettings(const QString &settingsJson)
{
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(settingsJson.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        setLastError(QStringLiteral("settings parse error: %1").arg(parseError.errorString()));
        qWarning().noquote() << "[hotkeys]" << m_lastError;
        return false;
    }
    if (!available()) {
        setLastError(QStringLiteral("hotkey FFI unavailable"));
        return false;
    }

    const QJsonObject root = document.object();
    const QJsonArray hotkeys = root.value(QStringLiteral("hotkeys")).toArray();

    QJsonArray pads;
    const QJsonArray settingsPads = root.value(QStringLiteral("soundboard"))
                                        .toObject()
                                        .value(QStringLiteral("pads"))
                                        .toArray();
    for (const QJsonValue &value : settingsPads) {
        const QJsonObject pad = value.toObject();
        QJsonObject row;
        row.insert(QStringLiteral("id"), pad.value(QStringLiteral("id")));
        row.insert(QStringLiteral("hotkey"), pad.value(QStringLiteral("hotkey")));
        row.insert(QStringLiteral("mode"), pad.value(QStringLiteral("mode")));
        row.insert(QStringLiteral("name"), pad.value(QStringLiteral("name")));
        pads.append(row);
    }

    const QString bindingsJson = compact(hotkeys);
    const QString padsJson = compact(pads);
    const QString signature = bindingsJson + QLatin1Char('\n') + padsJson
        + (m_defaultsEnabled ? QStringLiteral("\ndefaults") : QStringLiteral("\nnodefaults"));

    if (signature == m_signature && m_registeredForWindow) {
        // The same bindings were already applied to this window: do not churn
        // registrations when an unrelated settings field changed.
        return true;
    }
    m_signature = signature;
    m_bindingsJson = bindingsJson;
    m_padsJson = padsJson;

    // ---- conflicts (the crate owns duplicates, collisions and reserved keys)
    m_conflictsJson = QStringLiteral("{\"ok\":true,\"problems\":[],\"rows\":[]}");
    QHash<QString, QJsonObject> conflictRows;
    QHash<QString, QSet<QString>> rowKinds;
    QHash<QString, QStringList> rowMessages;
    m_conflictCount = 0;
    if (m_conflictsFn != nullptr) {
        char *raw = nullptr;
        const qint32 code = m_conflictsFn(bindingsJson.toUtf8().constData(),
                                          padsJson.toUtf8().constData(), &raw);
        if (code != FERROUS_HOTKEYS_OK || raw == nullptr) {
            setLastError(QStringLiteral("conflicts_json: %1 - %2")
                             .arg(code)
                             .arg(takeLastError()));
            if (raw != nullptr)
                m_stringFree(raw);
            qWarning().noquote() << "[hotkeys]" << m_lastError;
        } else {
            m_conflictsJson = QString::fromUtf8(raw);
            m_stringFree(raw);
            const QJsonObject conflicts =
                QJsonDocument::fromJson(m_conflictsJson.toUtf8()).object();
            const QJsonArray rows = conflicts.value(QStringLiteral("rows")).toArray();
            for (const QJsonValue &value : rows) {
                const QJsonObject row = value.toObject();
                const QString key = row.value(QStringLiteral("source")).toString()
                    + QLatin1Char(':') + QString::number(row.value(QStringLiteral("index")).toInt());
                conflictRows.insert(key, row);
            }
            const QJsonArray problems = conflicts.value(QStringLiteral("problems")).toArray();
            for (const QJsonValue &value : problems) {
                const QJsonObject problem = value.toObject();
                const QString kind = problem.value(QStringLiteral("kind")).toString();
                const QString severity = problem.value(QStringLiteral("severity")).toString();
                const QString message = problem.value(QStringLiteral("message")).toString();
                if (severity == QLatin1String("error"))
                    ++m_conflictCount;
                const QJsonArray problemRows = problem.value(QStringLiteral("rows")).toArray();
                for (const QJsonValue &rowValue : problemRows) {
                    const QJsonObject row = rowValue.toObject();
                    const QString key = row.value(QStringLiteral("source")).toString()
                        + QLatin1Char(':')
                        + QString::number(row.value(QStringLiteral("index")).toInt());
                    // Only error-severity kinds decide whether a row may
                    // register. Warnings (`same_action`, `bare_typing_key`) stay
                    // display text.
                    if (severity == QLatin1String("error"))
                        rowKinds[key].insert(kind);
                    if (!message.isEmpty())
                        rowMessages[key] << message;
                }
            }
        }
    }

    // ---- bindings: settings rows, pad rows, then the built-in default
    QVector<Binding> bindings;
    m_invalidCount = 0;
    bool hasRecordingBinding = false;

    auto appendChordBinding = [&](Binding binding, const QString &key,
                                  const QJsonObject &conflictRow) {
        QJsonObject normalized;
        QJsonArray errors;
        QJsonArray warnings;
        QString validationError;
        const bool validated = validateChord(binding.keys, &normalized, &errors, &warnings,
                                             &validationError);
        const QString canonical = normalized.value(QStringLiteral("canonical")).toString();
        if (!canonical.isEmpty())
            binding.canonical = canonical;
        if (binding.canonical.isEmpty())
            binding.canonical = conflictRow.value(QStringLiteral("canonical")).toString();

        for (const QJsonValue &value : warnings) {
            const QString text = value.toObject().value(QStringLiteral("message")).toString();
            if (!text.isEmpty())
                binding.warnings << text;
        }

        const QString conflictStatus =
            conflictRow.value(QStringLiteral("status")).toString();

        if (binding.keys.trimmed().isEmpty()) {
            binding.status = QStringLiteral("unbound");
            binding.message = QStringLiteral("no chord");
            binding.skipped = true;
            binding.skipReason = binding.message;
        } else if (!validated) {
            binding.status = QStringLiteral("error");
            binding.message = validationError;
            binding.skipped = true;
            binding.skipReason = validationError;
            ++m_invalidCount;
        } else if (!errors.isEmpty()) {
            binding.status = QStringLiteral("error");
            QStringList messages;
            for (const QJsonValue &value : errors) {
                const QString text = value.toObject().value(QStringLiteral("message")).toString();
                if (!text.isEmpty())
                    messages << text;
            }
            binding.message = messages.join(QStringLiteral("; "));
            binding.skipped = true;
            binding.skipReason = binding.message;
            ++m_invalidCount;
        } else {
            binding.status = conflictStatus.isEmpty() ? QStringLiteral("ok") : conflictStatus;
            const QStringList messages = rowMessages.value(key);
            if (!messages.isEmpty())
                binding.message = messages.join(QStringLiteral("; "));
            else if (!binding.warnings.isEmpty())
                binding.message = binding.warnings.constFirst();
            if (binding.status == QLatin1String("error")) {
                // A duplicate chord is allowed to register its first row; the
                // crate marks every row, so the registration pass keeps the
                // first canonical and skips the rest.
                bool duplicateOnly = !rowKinds.value(key).isEmpty();
                for (const QString &kind : rowKinds.value(key)) {
                    if (kind != QLatin1String("duplicate_chord")
                        && kind != QLatin1String("pad_collision")) {
                        duplicateOnly = false;
                    }
                }
                if (!duplicateOnly) {
                    binding.skipped = true;
                    binding.skipReason = binding.message;
                }
            } else if (binding.status == QLatin1String("unbound")) {
                binding.skipped = true;
                binding.skipReason = binding.message;
            }
        }
        bindings.append(binding);
    };

    for (int index = 0; index < hotkeys.size(); ++index) {
        const QJsonValue value = hotkeys.at(index);
        Binding binding;
        binding.source = QStringLiteral("hotkeys");
        binding.row = index;
        if (!value.isObject()) {
            binding.status = QStringLiteral("error");
            binding.message = QStringLiteral("the row is not a hotkey object");
            binding.skipped = true;
            ++m_invalidCount;
            bindings.append(binding);
            continue;
        }
        const QJsonObject row = value.toObject();
        binding.keys = row.value(QStringLiteral("keys")).toString();
        binding.action = row;
        binding.action.remove(QStringLiteral("keys"));
        binding.actionId = row.value(QStringLiteral("action")).toString();
        if (binding.actionId == QLatin1String("toggle_recording"))
            hasRecordingBinding = true;
        if (binding.actionId.isEmpty()) {
            binding.actionLabel = QStringLiteral("Missing action");
            binding.status = QStringLiteral("error");
            binding.message = QStringLiteral("the row has no 'action'");
            binding.skipped = true;
            ++m_invalidCount;
            bindings.append(binding);
            continue;
        }
        binding.actionLabel = m_actionLabels.value(binding.actionId,
                                                   prettifyAction(binding.actionId));
        const QString key = QStringLiteral("hotkeys:") + QString::number(index);
        appendChordBinding(binding, key, conflictRows.value(key));
    }

    for (int index = 0; index < pads.size(); ++index) {
        const QJsonObject pad = pads.at(index).toObject();
        const QString hotkey = pad.value(QStringLiteral("hotkey")).toString();
        if (hotkey.trimmed().isEmpty())
            continue;

        Binding binding;
        binding.source = QStringLiteral("pads");
        binding.row = index;
        binding.keys = hotkey;
        binding.padId = pad.value(QStringLiteral("id")).toString();
        binding.padMode = pad.value(QStringLiteral("mode")).toString();
        binding.actionId = QStringLiteral("play_sound");
        binding.action.insert(QStringLiteral("action"), binding.actionId);
        binding.action.insert(QStringLiteral("pad"), binding.padId);
        binding.action.insert(QStringLiteral("mode"), binding.padMode);
        binding.actionLabel = m_actionLabels.value(binding.actionId,
                                                   QStringLiteral("Play Soundboard Pad"));
        const QString key = QStringLiteral("pads:") + QString::number(index);
        appendChordBinding(binding, key, conflictRows.value(key));
    }

    // A first run has no settings.hotkeys at all, so the soak's recording chord
    // is registered as a shell built-in. It is never written back to settings,
    // and a user chord for the same action always wins.
    if (m_defaultsEnabled && !hasRecordingBinding) {
        Binding binding;
        binding.source = QStringLiteral("default");
        binding.row = -1;
        binding.keys = m_defaultKeys;
        binding.actionId = QStringLiteral("toggle_recording");
        binding.action.insert(QStringLiteral("action"), binding.actionId);
        binding.actionLabel = m_actionLabels.value(binding.actionId,
                                                   QStringLiteral("Start/Stop Recording"));
        binding.builtIn = true;
        const Chord chord = parseChord(m_defaultKeys);
        binding.canonical = chord.canonical;
        if (!chord.ok) {
            binding.status = QStringLiteral("error");
            binding.message = chord.error;
            binding.skipped = true;
            ++m_invalidCount;
        } else {
            binding.status = QStringLiteral("ok");
        }
        bindings.append(binding);
    }

    m_bindings = bindings;
    applyRegistrations();
    updateStatus();
    emit bindingsChanged();
    emit statusChanged();

    qInfo().noquote() << "[hotkeys] settings:" << bindingsJson.size() << "byte bindings,"
                      << pads.size() << "pad(s) |" << registrationCount() << "registered |"
                      << m_conflictCount << " conflict(s) |" << m_invalidCount << " invalid";
    return true;
}

void HotkeysBridge::applyRegistrations()
{
    clearRegistrations();
    if (m_hwnd == nullptr) {
        updateStatus();
        return;
    }
    m_registeredForWindow = true;

    QSet<QString> used;
    for (int index = 0; index < m_bindings.size(); ++index) {
        Binding &binding = m_bindings[index];
        binding.registered = false;
        binding.id = 0;
        binding.registrationError.clear();
        if (binding.skipped)
            continue;

        if (!binding.canonical.isEmpty() && used.contains(binding.canonical)) {
            binding.status = QStringLiteral("error");
            binding.message = QStringLiteral("duplicate chord: the first registration is kept");
            binding.skipped = true;
            binding.skipReason = binding.message;
            continue;
        }

        const Chord chord = parseChord(binding.canonical);
        if (!chord.ok) {
            binding.registrationError = chord.error;
            binding.skipped = true;
            binding.skipReason = chord.error;
            qWarning().noquote() << "[hotkeys] not registered:" << binding.keys << "-"
                                 << chord.error;
            continue;
        }
        if (m_nextId > static_cast<int>(kMaxHotkeyId))
            m_nextId = 1; // never reached in practice; ids stay monotonic per run

        const quint32 id = static_cast<quint32>(m_nextId++);
        if (RegisterHotKey(static_cast<HWND>(m_hwnd), static_cast<int>(id),
                           chord.winModifiers | MOD_NOREPEAT, chord.vk)
            == FALSE) {
            const quint32 error = static_cast<quint32>(GetLastError());
            binding.registrationError = QStringLiteral("RegisterHotKey failed for %1 "
                                                       "(error %2: %3)")
                                            .arg(chord.canonical)
                                            .arg(error)
                                            .arg(win32ErrorText(error));
            binding.status = QStringLiteral("unavailable");
            qWarning().noquote() << "[hotkeys]" << binding.registrationError
                                 << "- keeping the remaining bindings";
            // Do not mark the chord as used: another row with the same chord
            // reports the same OS error, which is the honest result.
            continue;
        }

        binding.registered = true;
        binding.id = id;
        m_idToBinding.insert(id, index);
        m_liveIds.append(id);
        used.insert(chord.canonical);
        qInfo().noquote() << "[hotkeys] registered id=" << id << "|" << chord.canonical
                          << "->" << binding.actionId
                          << (binding.builtIn ? "(built-in default)" : "");
    }
}

void HotkeysBridge::clearRegistrations()
{
    const HWND hwnd = static_cast<HWND>(m_hwnd);
    if (!m_liveIds.isEmpty()) {
        if (hwnd != nullptr && IsWindow(hwnd) != FALSE) {
            for (const quint32 id : m_liveIds) {
                if (UnregisterHotKey(hwnd, static_cast<int>(id)) == FALSE) {
                    const quint32 error = static_cast<quint32>(GetLastError());
                    qWarning().noquote() << "[hotkeys] UnregisterHotKey id=" << id
                                         << "failed (error" << error << ":"
                                         << win32ErrorText(error) << ")";
                }
            }
        } else {
            // The main window is already gone (Qt.quit() closes it before
            // aboutToQuit in some paths). Windows releases a window's hotkeys
            // when the window is destroyed; nothing is left registered.
            qInfo().noquote() << "[hotkeys] main window is gone; releasing"
                              << m_liveIds.size() << "hotkey(s) with the window";
        }
    }
    m_liveIds.clear();
    for (Binding &binding : m_bindings) {
        binding.registered = false;
        binding.id = 0;
    }
    m_idToBinding.clear();
    m_lastDispatch.clear();
    m_registeredForWindow = false;
}

void HotkeysBridge::unregisterAll()
{
    const int before = registrationCount();
    clearRegistrations();
    if (before > 0)
        qInfo().noquote() << "[hotkeys] unregistered" << before << "hotkey(s)";
    updateStatus();
    emit bindingsChanged();
    emit statusChanged();
}

void HotkeysBridge::updateStatus()
{
    m_statusText = QStringLiteral("hotkeys: %1 binding(s) · %2 registered · %3 conflict(s) · "
                                  "%4 invalid · defaults %5")
                       .arg(m_bindings.size())
                       .arg(registrationCount())
                       .arg(m_conflictCount)
                       .arg(m_invalidCount)
                       .arg(m_defaultsEnabled ? QStringLiteral("on") : QStringLiteral("off"));
}

QString HotkeysBridge::registrationListText() const
{
    QStringList rows;
    for (const Binding &binding : m_bindings) {
        if (!binding.registered)
            continue;
        rows << QStringLiteral("id=%1 %2 -> %3")
                    .arg(binding.id)
                    .arg(binding.canonical, binding.actionId);
    }
    return rows.join(QStringLiteral("; "));
}

void HotkeysBridge::execute(const Binding &binding)
{
    QString detail;
    const bool ok = executeAction(binding.action, &detail);
    const QString text = QStringLiteral("%1 -> %2 · %3%4")
                             .arg(binding.canonical.isEmpty() ? binding.keys
                                                              : binding.canonical,
                                  binding.actionLabel,
                                  ok ? QStringLiteral("ok") : QStringLiteral("not run"),
                                  detail.isEmpty() ? QString() : QStringLiteral(" (") + detail
                                                         + QLatin1Char(')'));
    m_lastTriggerText = text;
    qInfo().noquote() << "[hotkeys] action id=" << binding.id << "|" << binding.canonical
                      << "->" << binding.actionId << (ok ? "ok" : "not run")
                      << (detail.isEmpty() ? QString() : QStringLiteral("- ") + detail);
    emit actionExecuted(binding.actionId, ok, detail);
    emit statusChanged();
}

bool HotkeysBridge::executeAction(const QJsonObject &action, QString *detail)
{
    const QString id = action.value(QStringLiteral("action")).toString();

    auto setDetail = [detail](const QString &text) {
        if (detail != nullptr)
            *detail = text;
    };

    if (m_controls == nullptr) {
        setDetail(QStringLiteral("output bridge unavailable"));
        return false;
    }

    auto toggle = [](OutputState *slot, const QString &name, const std::function<bool()> &start,
                     const std::function<bool()> &stop, QString *why) -> bool {
        const QString state = slot != nullptr ? slot->state() : QString();
        if (state == QLatin1String("starting") || state == QLatin1String("running")) {
            const bool ok = stop();
            *why = ok ? name + QStringLiteral(" stopping") : name + QStringLiteral(" stop refused");
            return ok;
        }
        if (state == QLatin1String("stopping")) {
            *why = name + QStringLiteral(" is already stopping");
            return false;
        }
        const bool ok = start();
        *why = ok ? name + QStringLiteral(" starting") : name + QStringLiteral(" start refused");
        return ok;
    };

    if (id == QLatin1String("toggle_recording")) {
        QString why;
        const bool ok = toggle(m_controls->record(), QStringLiteral("recording"),
                               [this]() { return m_controls->startRecord(); },
                               [this]() { return m_controls->stopRecord(); }, &why);
        setDetail(why);
        return ok;
    }
    if (id == QLatin1String("toggle_streaming")) {
        QString why;
        const bool ok = toggle(m_controls->stream(), QStringLiteral("streaming"),
                               [this]() { return m_controls->startStream(QStringLiteral("{}")); },
                               [this]() { return m_controls->stopStream(); }, &why);
        setDetail(why);
        return ok;
    }
    if (id == QLatin1String("toggle_replay_buffer")) {
        QString why;
        const bool ok = toggle(m_controls->replay(), QStringLiteral("replay buffer"),
                               [this]() { return m_controls->startReplay(); },
                               [this]() { return m_controls->stopReplay(); }, &why);
        setDetail(why);
        return ok;
    }
    if (id == QLatin1String("save_replay")) {
        const bool ok = m_controls->saveReplay();
        setDetail(ok ? QStringLiteral("replay saved") : QStringLiteral("replay buffer not running"));
        return ok;
    }
    if (id == QLatin1String("switch_scene")) {
        const QString wanted = action.value(QStringLiteral("scene")).toString();
        if (m_engine == nullptr) {
            setDetail(QStringLiteral("engine unavailable"));
            return false;
        }
        const QJsonObject collection =
            QJsonDocument::fromJson(m_engine->collectionJson().toUtf8()).object();
        const QJsonArray scenes = collection.value(QStringLiteral("scenes")).toArray();
        int found = -1;
        for (int i = 0; i < scenes.size(); ++i) {
            if (scenes.at(i).toObject().value(QStringLiteral("name")).toString()
                == wanted) {
                found = i;
                break;
            }
        }
        if (found < 0) {
            setDetail(QStringLiteral("scene not found: %1").arg(wanted));
            return false;
        }
        const int current = collection.value(QStringLiteral("current")).toInt(-1);
        if (current == found) {
            setDetail(QStringLiteral("already on %1").arg(wanted));
            return true;
        }
        const bool ok = m_engine->setActiveScene(found);
        setDetail(ok ? QStringLiteral("scene -> %1 (index %2)").arg(wanted).arg(found)
                     : QStringLiteral("scene switch refused"));
        return ok;
    }
    if (id == QLatin1String("toggle_source_visibility")) {
        const QString sceneName = action.value(QStringLiteral("scene")).toString();
        const QString sourceName = action.value(QStringLiteral("source")).toString();
        if (m_engine == nullptr) {
            setDetail(QStringLiteral("engine unavailable"));
            return false;
        }
        const QJsonObject collection =
            QJsonDocument::fromJson(m_engine->collectionJson().toUtf8()).object();
        const QJsonArray scenes = collection.value(QStringLiteral("scenes")).toArray();
        quint64 sourceId = 0;
        bool visible = true;
        for (const QJsonValue &sceneValue : scenes) {
            const QJsonObject scene = sceneValue.toObject();
            if (scene.value(QStringLiteral("name")).toString() != sceneName)
                continue;
            const QJsonArray items = scene.value(QStringLiteral("items")).toArray();
            for (const QJsonValue &itemValue : items) {
                const QJsonObject item = itemValue.toObject();
                if (item.value(QStringLiteral("name")).toString() != sourceName)
                    continue;
                sourceId = item.value(QStringLiteral("id")).toVariant().toULongLong();
                visible = item.value(QStringLiteral("visible")).toBool(true);
                break;
            }
            break;
        }
        if (sourceId == 0) {
            setDetail(QStringLiteral("source not found: %1 / %2").arg(sceneName, sourceName));
            return false;
        }
        const bool ok = m_engine->setSourceVisible(sourceId, !visible);
        setDetail(ok ? QStringLiteral("source %1 -> %2")
                           .arg(sourceName, visible ? QStringLiteral("hidden")
                                                    : QStringLiteral("visible"))
                     : QStringLiteral("source visibility refused"));
        return ok;
    }
    if (id == QLatin1String("play_sound")) {
        const QString pad = action.value(QStringLiteral("pad")).toString();
        if (pad.isEmpty()) {
            setDetail(QStringLiteral("play_sound has no pad id"));
            return false;
        }
        emit soundboardPadRequested(pad, action.value(QStringLiteral("mode")).toString(), true);
        setDetail(QStringLiteral("pad %1 -> soundboard").arg(pad));
        return true;
    }
    if (id == QLatin1String("stop_all_sounds")) {
        emit stopAllSoundsRequested();
        setDetail(QStringLiteral("soundboard stop-all"));
        return true;
    }
    if (id == QLatin1String("toggle_mute")) {
        setDetail(QStringLiteral("toggle_mute is not wired to the mixer yet"));
        return false;
    }
    if (id == QLatin1String("transition")) {
        setDetail(QStringLiteral("no engine transition FFI export"));
        return false;
    }

    setDetail(QStringLiteral("unknown action '%1'").arg(id));
    return false;
}

void HotkeysBridge::dispatch(quint32 id)
{
    const auto iterator = m_idToBinding.constFind(id);
    if (iterator == m_idToBinding.constEnd()) {
        qInfo().noquote() << "[hotkeys] WM_HOTKEY for id" << id
                          << "is not owned by this bridge (reserved/expired binding)";
        return;
    }

    // MOD_NOREPEAT already stops the OS repeat, but a synthetic message (the
    // verify hook) or a driver that ignores the flag could still deliver the
    // same id twice in a row. Windows' fastest repeat is ~30/s, so 250 ms is
    // below the first repeat and above a double-click.
    const qint64 now = m_clock.elapsed();
    const qint64 last = m_lastDispatch.value(id, -1);
    if (last >= 0 && now - last < kRepeatGuardMs) {
        ++m_repeatsIgnored;
        qInfo().noquote() << "[hotkeys] ignored repeated WM_HOTKEY id=" << id << "after"
                          << (now - last) << "ms";
        emit statusChanged();
        return;
    }
    m_lastDispatch.insert(id, now);

    const int index = iterator.value();
    if (index < 0 || index >= m_bindings.size())
        return;
    execute(m_bindings.at(index));
}

bool HotkeysBridge::nativeEventFilter(const QByteArray &eventType, void *message,
                                      qintptr *result)
{
    if (eventType != "windows_generic_MSG" && eventType != "windows_dispatcher_MSG")
        return false;
    MSG *msg = static_cast<MSG *>(message);
    if (msg == nullptr || msg->message != WM_HOTKEY)
        return false;
    if (result != nullptr)
        *result = 0;
    dispatch(static_cast<quint32>(msg->wParam));
    return true;
}

bool HotkeysBridge::reserveChordForVerify(const QString &chord, bool reserve)
{
    if (!m_verifyMode || m_hwnd == nullptr) {
        qWarning().noquote() << "[hotkeys] reserveChordForVerify ignored outside verify mode";
        return false;
    }
    const Chord parsed = parseChord(chord);
    if (!parsed.ok) {
        qWarning().noquote() << "[hotkeys] reserveChordForVerify:" << parsed.error;
        return false;
    }

    if (reserve) {
        if (m_reservedVerifyVk != 0)
            return false;
        if (RegisterHotKey(static_cast<HWND>(m_hwnd),
                           static_cast<int>(m_reservedVerifyId),
                           parsed.winModifiers | MOD_NOREPEAT, parsed.vk)
            == FALSE) {
            const quint32 error = static_cast<quint32>(GetLastError());
            qWarning().noquote() << "[hotkeys] verify reservation failed for"
                                 << parsed.canonical << error << win32ErrorText(error);
            return false;
        }
        m_reservedVerifyVk = parsed.vk;
        m_reservedVerifyModifiers = parsed.winModifiers;
        qInfo().noquote() << "[hotkeys] (verify) reserved" << parsed.canonical
                          << "for another application";
        return true;
    }

    if (m_reservedVerifyVk == 0)
        return false;
    UnregisterHotKey(static_cast<HWND>(m_hwnd), static_cast<int>(m_reservedVerifyId));
    qInfo().noquote() << "[hotkeys] (verify) released the reserved chord";
    m_reservedVerifyVk = 0;
    m_reservedVerifyModifiers = 0;
    return true;
}

bool HotkeysBridge::simulateHotkeyForVerify(int id)
{
    if (!m_verifyMode || m_hwnd == nullptr)
        return false;
    // PostMessage, not SendMessage: the message goes through the window's
    // message queue and the native event filter exactly like the OS WM_HOTKEY.
    const BOOL posted = PostMessageW(static_cast<HWND>(m_hwnd), WM_HOTKEY,
                                     static_cast<WPARAM>(id), 0);
    qInfo().noquote() << "[hotkeys] (verify) posted WM_HOTKEY id=" << id
                      << "| posted:" << (posted != FALSE);
    return posted != FALSE;
}

bool HotkeysBridge::isRegisteredId(int id) const
{
    return m_idToBinding.contains(static_cast<quint32>(id));
}

QVariantMap HotkeysBridge::inspectChord(const QString &chord) const
{
    QVariantMap out;
    const Chord parsed = parseChord(chord);
    out.insert(QStringLiteral("ok"), parsed.ok);
    out.insert(QStringLiteral("canonical"), parsed.canonical);
    QStringList modifiers;
    for (const QJsonValue &value : parsed.modifiers)
        modifiers << value.toString();
    out.insert(QStringLiteral("modifiers"), modifiers);
    out.insert(QStringLiteral("key"), parsed.key);
    out.insert(QStringLiteral("vk"), static_cast<int>(parsed.vk));
    out.insert(QStringLiteral("windowModifiers"), static_cast<int>(parsed.winModifiers));
    out.insert(QStringLiteral("error"), parsed.error);
    return out;
}

QString HotkeysBridge::verifyReport() const
{
    QJsonObject report;
    report.insert(QStringLiteral("available"), available());
    report.insert(QStringLiteral("abi"), m_abiVersionText);
    report.insert(QStringLiteral("bindings"), m_bindings.size());
    report.insert(QStringLiteral("registered"), registrationCount());
    report.insert(QStringLiteral("conflicts"), m_conflictCount);
    report.insert(QStringLiteral("invalid"), m_invalidCount);
    report.insert(QStringLiteral("defaults"), m_defaultsEnabled);
    report.insert(QStringLiteral("defaultChord"), m_defaultKeys);
    report.insert(QStringLiteral("lastTrigger"), m_lastTriggerText);
    report.insert(QStringLiteral("repeatsIgnored"), m_repeatsIgnored);

    QJsonArray registered;
    for (const Binding &binding : m_bindings) {
        if (!binding.registered)
            continue;
        QJsonObject row;
        row.insert(QStringLiteral("id"), static_cast<int>(binding.id));
        row.insert(QStringLiteral("chord"), binding.canonical);
        row.insert(QStringLiteral("action"), binding.actionId);
        row.insert(QStringLiteral("source"), binding.source);
        registered.append(row);
    }
    report.insert(QStringLiteral("ids"), registered);
    return QString::fromUtf8(QJsonDocument(report).toJson(QJsonDocument::Compact));
}
