#pragma once

#include <QElapsedTimer>
#include <QHash>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>

#include <ferrous.h>

// The soundboard exports and FerrousSoundPad are additive: this unit cannot compile against a
// header generated before them. Regenerate it with cbindgen (docs/wip/ui-parity/SOUNDBOARD-PLAYBACK.md).
#if !defined(FERROUS_SOUND_MODE_ONE_SHOT)
#error "include/ferrous.h predates the soundboard ABI - regenerate it with cbindgen (docs/wip/ui-parity/SOUNDBOARD-PLAYBACK.md)"
#endif

class EngineBridge;

// Soundboard store: pad persistence plus the engine-backed playback the dock drives.
//
// Two jobs, kept apart:
//
//   * Persistence. padAdded / padRemoved / padPatched rewrite the small JSON document with
//     QSaveFile. The panel passes its whole model, so the store never owns UI state and never
//     invents ids; the document is loaded once at startup and pushed through
//     SoundboardPanel::setPads(). The file is a temp file in normal runs and
//     <verify-dir>/soundboard-pads.json in evidence runs, so no user profile is touched.
//
//   * Playback. noteTriggered / noteReleased / noteStopAll / previewPad marshal the pad to the
//     engine's own soundboard (ferrous_soundboard_play / _release / _stop_all) and
//     playingIds reads ferrous_soundboard_playing_json so the dock lights the pads that are
//     actually audible. The engine decodes each file once, mixes the voices on its own 10 ms
//     cadence and pushes them into the permanent "Soundboard" mixer channel, so the board's level
//     is that channel's fader and it goes through the same master bus and limiter as everything
//     else. Nothing is mixed here.
//
//   * The five exports are additive, so they are resolved from the already-loaded DLL with
//     QLibrary (the same pattern as MixerBridge's audio extras): a DLL that predates this ABI
//     leaves the pointers null, playbackAvailable goes false and playbackStatus names the reason
//     instead of the dock offering a dead control.
//
//   * The pad model stores a sound *name* (the persisted format is unchanged), while the engine
//     needs a file. resolvePadFile() accepts an absolute path in soundPath/file/soundName, then
//     searches the directories the starter sounds live in, then the engine's own
//     settings.soundboard.pads (the seeded starter library). A miss is reported in
//     playbackStatus, not played as silence.
//
//   * Playing state is polled at 4 Hz by one timer in this object (never one timer per pad),
//     and only while something is playing or has just been asked to. A fresh play is merged in
//     optimistically for at most 2 s so the pad does not blink while the decoder starts; the
//     engine's list is the truth after that. Idle means no timer and no FFI calls.
//
// Hold-momentary pads stop with release; latch/toggle pads use the retrigger stop rule on the
// next press, because the engine has no per-pad stop and "play with stop-if-playing" is that
// toggle. The panel already decides which gesture a press is; this class only translates it.
//
// Requires the regenerated include/ferrous.h: FerrousSoundPad and the ferrous_soundboard_*
// exports. See docs/wip/ui-parity/SOUNDBOARD-PLAYBACK.md.
class SoundboardStore : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString storagePath READ storagePath NOTIFY storagePathChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusTextChanged)
    Q_PROPERTY(QString lastAction READ lastAction NOTIFY lastActionChanged)
    // Engine-backed playback (empty/false when the DLL predates the soundboard ABI or the
    // engine is not running; playbackStatus then says which).
    Q_PROPERTY(bool playbackAvailable READ playbackAvailable NOTIFY playbackChanged)
    Q_PROPERTY(QString playbackStatus READ playbackStatus NOTIFY playbackChanged)
    Q_PROPERTY(QStringList playingIds READ playingIds NOTIFY playbackChanged)
    Q_PROPERTY(int playingCount READ playingCount NOTIFY playbackChanged)
    Q_PROPERTY(int padCount READ padCount NOTIFY statusTextChanged)

public:
    explicit SoundboardStore(EngineBridge *engine = nullptr, QObject *parent = nullptr);

    QString storagePath() const { return m_storagePath; }
    QString statusText() const { return m_statusText; }
    QString lastAction() const { return m_lastAction; }
    bool playbackAvailable() const;
    QString playbackStatus() const { return m_playbackStatus; }
    QStringList playingIds() const;
    int playingCount() const;
    int padCount() const { return m_padCount; }

    void setStoragePath(const QString &path);

    // Returns the persisted pads (empty when the file is absent or invalid).
    Q_INVOKABLE QVariantList load();

    // Rewrites the temp document atomically from the panel's pad model.
    Q_INVOKABLE bool persist(const QVariantList &pads);

    // Pad pressed: resolves the file and queues playback (mode from holdMode, rule from
    // retrigger). Reports why into playbackStatus when it cannot play.
    Q_INVOKABLE void noteTriggered(const QVariantMap &pad);
    // Pad released: release for a momentary pad, the stop rule for a latch/toggle pad that is
    // believed to be sounding. A no-op when the engine is unavailable.
    Q_INVOKABLE void noteReleased(const QString &padId);
    Q_INVOKABLE void noteStopAll();
    // Editor "Test": plays the file once, whatever the pad's own mode, and lets the engine own
    // the lifetime (no local timer). The indicator comes from the playing poll.
    Q_INVOKABLE void previewPad(const QVariantMap &pad);
    // Live ducking (dB, channel ids). 0 dB is off; returns false when the engine is unavailable.
    Q_INVOKABLE bool setDucking(double db, const QStringList &channels = QStringList());
    Q_INVOKABLE void noteBrowse(const QString &padId);

signals:
    void storagePathChanged();
    void statusTextChanged();
    void lastActionChanged();
    void playbackChanged();

private:
    void setStatus(const QString &status);
    void setLastAction(const QString &action);
    void setPlaybackStatus(const QString &status);
    void resolveExports();
    void startPolling();
    void pollPlaying();
    void stopPad(const QString &padId);
    QString resolvePadFile(const QVariantMap &pad, const QString &padId);
    void loadLibraryFiles();
    void rememberPads(const QVariantList &pads);
    void rememberPad(const QVariantMap &pad);
    bool queuePad(const QString &padId, const QString &path, double volume, quint8 mode,
                  quint8 retrigger, bool optimistic);
    bool playPad(const QString &padId, const QString &path, double volume, quint8 mode,
                 quint8 retrigger);
    void reportCode(const char *what, qint32 code);
    QString unavailableReason() const;

    EngineBridge *m_engine = nullptr;

    // Resolved exports (null on a DLL that predates the soundboard ABI).
    using SoundPlayFn = qint32 (*)(FerrousEngine *, const FerrousSoundPad *);
    using SoundReleaseFn = qint32 (*)(FerrousEngine *, const char *);
    using SoundStopAllFn = qint32 (*)(FerrousEngine *);
    using SoundPlayingJsonFn = qint32 (*)(FerrousEngine *, char **);
    using SoundSetDuckingFn = qint32 (*)(FerrousEngine *, float, const char *);
    using StringFreeFn = void (*)(char *);
    QLibrary *m_library = nullptr;
    SoundPlayFn m_play = nullptr;
    SoundReleaseFn m_release = nullptr;
    SoundStopAllFn m_stopAll = nullptr;
    SoundPlayingJsonFn m_playingJson = nullptr;
    SoundSetDuckingFn m_setDucking = nullptr;
    StringFreeFn m_stringFree = nullptr;
    bool m_resolved = false;
    bool m_lastAvailable = false;

    // The last pad model, by pad id: noteReleased needs the mode of a pad whose press happened
    // earlier (and after a load, before any press at all).
    QHash<QString, QVariantMap> m_pads;
    // Engine settings soundboard pad files, by pad id and by file name (resolved lazily).
    QHash<QString, QString> m_libraryFiles;
    bool m_libraryFilesReady = false;

    QTimer m_playingTimer;
    QElapsedTimer m_clock;
    QStringList m_playing;
    // Pads played in the last 2 s that the poll has not confirmed yet (startup grace).
    QHash<QString, qint64> m_pending;
    // Stops deferred until the poll first sees the voice (see noteReleased).
    QHash<QString, qint64> m_stopOnConfirm;

    QString m_storagePath;
    QString m_statusText = QStringLiteral("soundboard: no pads loaded");
    QString m_lastAction;
    QString m_playbackStatus;
    int m_padCount = 0;
};
