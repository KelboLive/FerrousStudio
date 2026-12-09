#pragma once

#include <QAbstractNativeEventFilter>
#include <QElapsedTimer>
#include <QHash>
#include <QJsonArray>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>

#include <ferrous_hotkeys.h>

class EngineBridge;
class ControlsBridge;
class QEvent;
class QWindow;

// Global hotkeys for the Qt shell.
//
// The hotkey *model* lives in `ferrous_hotkeys_ffi.dll` (chord parsing,
// validation, conflicts and matching); this bridge is the OS half:
//
//   1. load `settings.hotkeys` (and `settings.soundboard.pads[].hotkey`) from
//      the live engine document (`ferrous_engine_settings_json`),
//   2. validate every chord and collect conflicts through the crate,
//   3. register every valid, conflict-free chord with Win32 `RegisterHotKey`
//      on the main window, one id per binding,
//   4. turn `WM_HOTKEY` back into the binding and execute its action through
//      the existing engine/output ABI.
//
// Registration policy (documented in ui-qt/README.md):
//   * the first occurrence of a duplicate chord wins; later rows are reported
//     as `duplicate_chord` and not registered;
//   * a chord another application already holds is reported by chord and the
//     remaining bindings are still registered;
//   * every `loadSettings()`/rebind unregisters the previous set first, so a
//     removed, disabled or edited binding never lingers;
//   * `RegisterHotKey` is called with `MOD_NOREPEAT`, and a per-id 250 ms guard
//     drops a repeated `WM_HOTKEY` (synthetic sends, drivers that ignore
//     `MOD_NOREPEAT`) so a held key is never a stream of toggles.
//
// Soundboard pads are played by the panel (and the engine's own soundboard): `play_sound`
// and `stop_all_sounds` are forwarded to QML (`soundboardPadRequested` /
// `stopAllSoundsRequested`), which calls the Soundboard panel. `RegisterHotKey` has no
// release event, so a momentary pad is triggered and released as a one-shot; true Hold-pad
// release needs a low-level hook (the remaining-work note in README.md).
//
// The bridge is Windows-only (it already targets this shell); the event filter
// is compiled against `windows.h` in the .cpp.
class HotkeysBridge final : public QObject, public QAbstractNativeEventFilter
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY statusChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY statusChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY statusChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY statusChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)

    // ---- bindings (read-only projection for the Settings window) ----------
    Q_PROPERTY(QVariantList bindings READ bindings NOTIFY bindingsChanged)
    Q_PROPERTY(int bindingCount READ bindingCount NOTIFY bindingsChanged)
    Q_PROPERTY(int registrationCount READ registrationCount NOTIFY bindingsChanged)
    Q_PROPERTY(int conflictCount READ conflictCount NOTIFY bindingsChanged)
    Q_PROPERTY(int invalidCount READ invalidCount NOTIFY bindingsChanged)
    Q_PROPERTY(QString conflictsJson READ conflictsJson NOTIFY bindingsChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY bindingsChanged)
    Q_PROPERTY(QString defaultChord READ defaultChord CONSTANT)
    Q_PROPERTY(QString lastTriggerText READ lastTriggerText NOTIFY statusChanged)
    Q_PROPERTY(int repeatsIgnored READ repeatsIgnored NOTIFY statusChanged)
    Q_PROPERTY(int firstRegisteredId READ firstRegisteredId NOTIFY bindingsChanged)

    // ---- chord capture (Settings → Hotkeys → Record) ----------------------
    // While `capturing` is true the bridge consumes key presses application
    // wide: a non-modifier key becomes a chord, Escape cancels, a modifier on
    // its own is ignored, and any mouse press or window deactivation cancels.
    // Nothing is written here; QML stores the accepted canonical text in the
    // Settings document and Apply is still the only path to the engine.
    Q_PROPERTY(bool capturing READ capturing NOTIFY captureChanged)
    Q_PROPERTY(int captureRow READ captureRow NOTIFY captureChanged)

public:
    explicit HotkeysBridge(EngineBridge *engine, ControlsBridge *controls,
                           QObject *parent = nullptr);
    ~HotkeysBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }
    QString lastError() const { return m_lastError; }

    QVariantList bindings() const;
    int bindingCount() const { return m_bindings.size(); }
    int registrationCount() const;
    int conflictCount() const { return m_conflictCount; }
    int invalidCount() const { return m_invalidCount; }
    QString conflictsJson() const { return m_conflictsJson; }
    QString statusText() const { return m_statusText; }
    QString defaultChord() const { return m_defaultKeys; }
    QString lastTriggerText() const { return m_lastTriggerText; }
    int repeatsIgnored() const { return m_repeatsIgnored; }
    int firstRegisteredId() const;
    bool capturing() const { return m_capturing; }
    int captureRow() const { return m_captureRow; }

    // Registration target. The main window is registered once it exists; a
    // load that happened before it is applied here.
    void setWindow(QWindow *window);

    // Verify-only helpers. Both are inert outside `setVerifyMode(true)`:
    //   * reserveChordForVerify() simulates another application holding a
    //     chord (RegisterHotKey with a dedicated id) so the failure path is
    //     exercised on a machine where the chord is actually free;
    //   * simulateHotkeyForVerify() posts a real `WM_HOTKEY` to the main
    //     window, so it travels through the same native filter as the OS
    //     message (PostMessage, not a direct call).
    void setVerifyMode(bool on) { m_verifyMode = on; }
    Q_INVOKABLE bool reserveChordForVerify(const QString &chord, bool reserve);
    Q_INVOKABLE bool simulateHotkeyForVerify(int id);
    Q_INVOKABLE bool isRegisteredId(int id) const;

    // The built-in soak binding (Ctrl+Alt+Shift+F12 -> toggle_recording) is
    // added when the settings contain no recording binding at all. It is never
    // written back to settings. Evidence runs disable it to prove zero
    // registrations for an empty list.
    Q_INVOKABLE void setDefaultsEnabled(bool enabled);

    // ---- Settings editor: capture + document helpers ----------------------
    // `hotkeysJson` is the *candidate* settings.hotkeys array (the row being
    // edited already included; for a new row it is appended by the caller), so
    // the conflict check sees unsaved edits. The bridge never writes settings.
    Q_INVOKABLE void beginCapture(int row, const QString &hotkeysJson);
    Q_INVOKABLE void cancelCapture();
    // Format + validate + conflict-check one chord against a candidate list.
    // `row` is the index being edited, or -1 for "is this chord free?".
    Q_INVOKABLE QVariantMap resolveChord(const QString &chord,
                                         const QString &hotkeysJson,
                                         int row = -1) const;
    // The action catalog (`ferrous_hotkeys_actions_json`), one map per action.
    Q_INVOKABLE QVariantList hotkeyActions() const;
    Q_INVOKABLE QString hotkeyActionLabel(const QString &actionId) const;
    // Pure array transforms used by the editor (and the evidence run): keep
    // every field the crate persisted, only touch what the operation names.
    Q_INVOKABLE QString hotkeysWithKeys(const QString &hotkeysJson, int row,
                                        const QString &keys) const;
    Q_INVOKABLE QString hotkeysWithoutRow(const QString &hotkeysJson, int row) const;
    Q_INVOKABLE QString hotkeysWithRow(const QString &hotkeysJson,
                                       const QString &actionJson,
                                       const QString &keys) const;

    // Evidence-only: feed a synthetic key through the same decision function
    // the application event filter calls (no QKeyEvent needed). Returns the
    // decision map; a rejected chord leaves capture active.
    Q_INVOKABLE QVariantMap captureKeyForVerify(int key, int modifiers);

    Q_INVOKABLE bool loadSettings(const QString &settingsJson);
    Q_INVOKABLE bool loadFromEngine();
    Q_INVOKABLE void unregisterAll();
    Q_INVOKABLE QVariantMap inspectChord(const QString &chord) const;
    Q_INVOKABLE QVariantMap bindingAt(int row) const;
    Q_INVOKABLE QString verifyReport() const;

signals:
    void statusChanged();
    void bindingsChanged();
    // An action ran. `ok` is false when the shell has no path for it (e.g.
    // ToggleMute) or the engine refused the request.
    void actionExecuted(const QString &action, bool ok, const QString &detail);
    // Soundboard hooks (the panel owns the pad model and its visual state).
    // `mode` is the pad's hold mode; RegisterHotKey has no release, so the QML
    // side ends a momentary pad immediately (one-shot from a global key).
    void soundboardPadRequested(const QString &padId, const QString &mode, bool pressed);
    void stopAllSoundsRequested();

    // Chord capture. `row` is the index in settings.hotkeys the caller passed
    // to beginCapture (a new row uses its future index). `canonical` is the
    // crate's canonical text and is the only form the editor stores.
    void captureChanged();
    void chordCaptured(int row, const QString &canonical);
    void captureRejected(int row, const QString &message);
    void captureCancelled(int row);

protected:
    bool nativeEventFilter(const QByteArray &eventType, void *message,
                           qintptr *result) override;
    bool eventFilter(QObject *watched, QEvent *event) override;

private:
    struct Binding {
        QString source;            // "hotkeys" | "pads" | "default"
        int row = -1;              // index in that source's array
        QString keys;              // persisted text
        QString canonical;         // crate-normalised chord
        QJsonObject action;        // {action, ...params}; play_sound for pads
        QString actionId;
        QString actionLabel;
        QString padId;
        QString padMode;
        QString status = QStringLiteral("unbound");
        QString message;
        bool builtIn = false;
        bool skipped = false;      // conflict/invalid, not registered
        QString skipReason;
        bool registered = false;
        quint32 id = 0;
        QString registrationError;
        QStringList warnings;
    };

    struct Chord {
        bool ok = false;
        QString canonical;
        QJsonArray modifiers;
        QString key;
        quint32 winModifiers = 0;
        quint32 vk = 0;
        QString error;
    };

    struct CaptureDecision {
        enum Outcome { Ignore, Cancel, Reject, Accept };
        Outcome outcome = Ignore;
        QString canonical;
        QString message;
        QJsonArray warnings;
        QString conflictsJson;
    };

    using AbiVersionFn = quint32 (*)();
    using VersionStringFn = const char *(*)();
    using LastErrorFn = const char *(*)();
    using StringFreeFn = void (*)(char *);
    using ActionsJsonFn = qint32 (*)(char **);
    using FormatFn = qint32 (*)(const char *, char **);
    using ValidateFn = qint32 (*)(const char *, char **);
    using ConflictsFn = qint32 (*)(const char *, const char *, char **);
    using MatchFn = qint32 (*)(const char *, const char *, const char *, char **);
    using DefaultsFn = qint32 (*)(char **);

    void loadLibrary();
    void loadActionCatalog();
    void applyRegistrations();
    void clearRegistrations();
    void dispatch(quint32 id);
    void execute(const Binding &binding);
    bool executeAction(const QJsonObject &action, QString *detail);
    Chord parseChord(const QString &text) const;
    bool validateChord(const QString &text, QJsonObject *normalized, QJsonArray *errors,
                       QJsonArray *warnings, QString *error) const;
    CaptureDecision decideCapture(int row, const QString &hotkeysJson, int key,
                                  int modifiers) const;
    CaptureDecision resolveChordText(int row, const QString &hotkeysJson,
                                     const QString &text) const;
    QVariantMap handleCaptureKey(int key, int modifiers);
    static QVariantMap decisionMap(const CaptureDecision &decision);
    static QString qtKeyName(int key, bool keypad, bool *ok);
    static QString joinIssues(const QJsonArray &issues);
    QString takeLastError() const;
    void setLastError(const QString &error);
    void updateStatus();
    QString registrationListText() const;
    static quint32 virtualKeyFor(const QString &key);
    static quint32 modifiersFor(const QJsonArray &modifiers, bool *ok);
    EngineBridge *m_engine = nullptr;
    ControlsBridge *m_controls = nullptr;
    QWindow *m_window = nullptr;
    void *m_hwnd = nullptr;
    bool m_verifyMode = false;
    bool m_defaultsEnabled = true;
    bool m_registeredForWindow = false;

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    QString m_lastError;
    bool m_abiOk = false;

    AbiVersionFn m_abiVersionFn = nullptr;
    VersionStringFn m_versionStringFn = nullptr;
    LastErrorFn m_lastErrorFn = nullptr;
    StringFreeFn m_stringFree = nullptr;
    ActionsJsonFn m_actionsFn = nullptr;
    FormatFn m_formatFn = nullptr;
    ValidateFn m_validateFn = nullptr;
    ConflictsFn m_conflictsFn = nullptr;
    MatchFn m_matchFn = nullptr;
    DefaultsFn m_defaultsFn = nullptr;

    QHash<QString, QString> m_actionLabels;
    QHash<QString, QString> m_actionParams; // first param name per action, for logs
    QJsonArray m_actionCatalog;

    QVector<Binding> m_bindings;
    QHash<quint32, int> m_idToBinding;
    // Every id currently held with RegisterHotKey. Kept separately from the
    // binding list because loadSettings replaces that list before the old ids
    // are released (the previous registrations must still be findable).
    QVector<quint32> m_liveIds;
    QString m_bindingsJson = QStringLiteral("[]");
    QString m_padsJson = QStringLiteral("[]");
    QString m_signature;
    QString m_conflictsJson = QStringLiteral("{\"ok\":true,\"problems\":[],\"rows\":[]}");
    QString m_statusText = QStringLiteral("hotkeys: not loaded");
    QString m_lastTriggerText;
    QString m_defaultKeys = QStringLiteral("Ctrl+Alt+Shift+F12");
    int m_conflictCount = 0;
    int m_invalidCount = 0;
    int m_nextId = 1;
    int m_repeatsIgnored = 0;

    bool m_capturing = false;
    int m_captureRow = -1;
    QString m_captureHotkeysJson;

    QElapsedTimer m_clock;
    QHash<quint32, qint64> m_lastDispatch;
    quint32 m_reservedVerifyId = 0x7ffe;
    quint32 m_reservedVerifyVk = 0;
    quint32 m_reservedVerifyModifiers = 0;
};
