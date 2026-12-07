#pragma once

#include <QAbstractListModel>
#include <QElapsedTimer>
#include <QHash>
#include <QLibrary>
#include <QObject>
#include <QSet>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>

#include <ferrous.h>

class EngineBridge;

// Engine-backed audio mixer for the bottom Mixer dock.
//
// The bridge *is* the channel model (QAbstractListModel), so QML delegates bind
// to roles and never rebuild a JS array per tick.
//
// Meter policy (binding ABI rule):
//   * `ferrous_audio_snapshot` is called from exactly one QTimer, here, and
//     nowhere else. The engine's LevelTap::take() is destructive, so a second
//     reader would split the signal. `ferrous_audio_levels` and
//     `ferrous_audio_master_levels` are tooling-only and are not even resolved
//     by EngineBridge.
//   * The timer runs at 30 Hz while the main window is active and 10 Hz while
//     it is not, matching the egui shell's meter policy.
//   * The snapshot stride is sizeof(FerrousAudioStrip); EngineBridge grows its
//     buffer and re-polls when the channel count exceeds the capacity.
//
// Loudness (`ferrous_audio_loudness` / `_master_loudness`) is non-destructive,
// so it has its own 4 Hz timer, separate from the 30 Hz snapshot. `valid` is a
// bit mask (0 integrated, 1 short-term, 2 true peak, 3 LRA) because silence is
// `None`, never -inf; an unset bit is shown as a dim -70 floor. A reading whose
// `updated_ms` is more than 5 s behind `ferrous_audio_loudness_clock_ms()` is
// marked stale and dimmed.
//
// That 4 Hz timer has two consumers: the Mixer dock and the status bar's stream-health row. It
// runs while EITHER surface is visible and the engine is ready, so the health row never shows a
// verdict cached from the last time the dock was open. It is still one timer and one read per
// tick: the row adds no sampler and no extra FFI rate. `setHealthRowVisible()` is the row's
// demand input; `healthRowDemand` is its effective value after the engine/FFI gates, and the
// status bar is the only writer. `loudnessLive` is the freshness gate the row reads: true only
// while that poll is active and the engine's own `updated_ms` is inside kLoudnessStaleMs, so a
// stopped poll (engine gone, both surfaces hidden) withdraws the last verdict to "no reading
// yet" instead of freezing it.
//
// The panel judges the master against a user-facing target: `loudnessTarget`
// (LUFS, QSettings-backed, shell-only) and the derived `loudnessState` /
// `loudnessVerdictText` / `loudnessHint` / `peaksClipping`. INT/TP/LRA stay the
// source (nothing is faked); the verdict is just their plain-language view and
// reads "unknown" until the first fresh integrated measurement.
//
// Slow state (`ferrous_audio_state_json`) is polled at 2 Hz for solo,
// master_volume, buffered_ms, the track count and `selected_devices`. It is
// non-destructive.
//
// Solo is global and per channel: while any channel is soloed, every channel
// that is not is silent in all track sends and in the monitor mix. Mute state
// and the fader are untouched, so clearing the last solo restores exactly the
// previous audible set; a muted channel stays silent even when soloed. The
// engine re-derives that predicate from its live channel list, so the bridge
// only mirrors `solo` from the JSON.
//
// Fader drags are coalesced: the model updates immediately (the handle follows
// the pointer), but the FFI write is debounced to one call per channel per
// ~50 ms, plus an immediate flush on release (`commitVolume`). The master fader
// uses the same coalescing (`commitMasterVolume`).
//
// Master monitor (`ferrous_audio_set_master_monitor`) is a tap on the post-mix
// master bus, not a channel mode: the ◉ key here never touches a channel's own
// `monitor`. Off plays only the channel monitor sum; MonitorOnly plays the
// limited master instead of it; MonitorAndOutput adds the master to it. The
// state JSON's `master_monitor` (0/1/2) is the source of truth, polled at 2 Hz.
//
// The master brickwall limiter holds the program bus at -0.8 dBFS. Its gain
// reduction comes from `ferrous_audio_master_limiter`, which is
// non-destructive, so it is read on the same 30 Hz timer as the meters and
// never touches the destructive snapshot.
//
// Both exports postdate EngineBridge's typed audio wrappers, so this bridge
// resolves them from the already-loaded DLL itself (`resolveAudioExtras`). A
// DLL that predates them leaves the pointers null: `masterMonitorAvailable` and
// `limiterAvailable` go false and the panel draws no control rather than a dead
// one.
//
// Device switching blocks in the driver for up to 5 s, so it runs on the thread
// pool through EngineBridge::requestAudioDeviceSwitch(). On failure the engine
// leaves the previous device open; the bridge keeps the last `selected_devices`
// and shows the engine's own message.
class MixerBridge final : public QAbstractListModel
{
    Q_OBJECT
    Q_PROPERTY(bool available READ available NOTIFY statusChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)
    Q_PROPERTY(int channelCount READ rowCount NOTIFY countChanged)
    Q_PROPERTY(int meterHz READ meterHz NOTIFY meterRateChanged)
    Q_PROPERTY(int loudnessHz READ loudnessHz NOTIFY meterRateChanged)
    Q_PROPERTY(int stateHz READ stateHz NOTIFY meterRateChanged)
    Q_PROPERTY(int trackCount READ trackCount NOTIFY stateChanged)

    // ---- loudness demand + freshness (status-bar health row) --------------
    // `healthRowDemand` is the effective demand of the status bar's health row: the row is
    // visible, the engine is ready and the loudness export exists. While it is true the ONE 4 Hz
    // loudness timer runs even with the Mixer dock closed. `loudnessLive` is the freshness gate:
    // that poll is active and the engine's reading is inside kLoudnessStaleMs (5 s).
    Q_PROPERTY(bool healthRowDemand READ healthRowDemand NOTIFY healthRowDemandChanged)
    Q_PROPERTY(bool loudnessLive READ loudnessLive NOTIFY loudnessChanged)

    // ---- solo -------------------------------------------------------------
    Q_PROPERTY(bool anySolo READ anySolo NOTIFY soloChanged)
    Q_PROPERTY(QString soloStatus READ soloStatus NOTIFY soloChanged)
    Q_PROPERTY(bool soloFfiAvailable READ soloFfiAvailable NOTIFY statusChanged)

    // ---- device selection -------------------------------------------------
    Q_PROPERTY(QString selectedDevicesText READ selectedDevicesText NOTIFY stateChanged)
    Q_PROPERTY(QString selectedDesktopDevice READ selectedDesktopDevice NOTIFY stateChanged)
    Q_PROPERTY(QString selectedMicDevice READ selectedMicDevice NOTIFY stateChanged)
    Q_PROPERTY(QStringList outputDevices READ outputDevices NOTIFY devicesChanged)
    Q_PROPERTY(QStringList inputDevices READ inputDevices NOTIFY devicesChanged)
    Q_PROPERTY(QString devicesStatus READ devicesStatus NOTIFY devicesChanged)
    Q_PROPERTY(bool devicePending READ devicePending NOTIFY deviceChanged)
    Q_PROPERTY(QString devicePendingText READ devicePendingText NOTIFY deviceChanged)
    Q_PROPERTY(QString deviceResultText READ deviceResultText NOTIFY deviceChanged)
    Q_PROPERTY(QString deviceError READ deviceError NOTIFY deviceChanged)
    Q_PROPERTY(bool deviceFfiAvailable READ deviceFfiAvailable NOTIFY statusChanged)

    // ---- master strip (track 1) -------------------------------------------
    // Peak/RMS are linear; *Text is dB.
    Q_PROPERTY(double masterPeak READ masterPeak NOTIFY masterChanged)
    Q_PROPERTY(double masterRms READ masterRms NOTIFY masterChanged)
    Q_PROPERTY(double masterHeld READ masterHeld NOTIFY masterChanged)
    Q_PROPERTY(QString masterPeakText READ masterPeakText NOTIFY masterChanged)
    Q_PROPERTY(QString masterRmsText READ masterRmsText NOTIFY masterChanged)
    Q_PROPERTY(double masterVolumeDb READ masterVolumeDb NOTIFY masterVolumeChanged)
    Q_PROPERTY(QString masterGainText READ masterGainText NOTIFY masterVolumeChanged)
    Q_PROPERTY(bool masterVolumeFfiAvailable READ masterVolumeFfiAvailable NOTIFY statusChanged)
    // Post-mix master mute: the fader keeps its position (audio ABI 1.1+).
    Q_PROPERTY(bool masterMuted READ masterMuted NOTIFY masterMuteChanged)
    // Master monitor: a tap on the post-mix master bus, not a channel mode (audio ABI 1.1+).
    // `masterMonitorAvailable` is false when the loaded DLL predates the export, so the panel
    // draws no ◉ key instead of a dead control. `masterMonitorMode` is 0 off, 1 monitor only,
    // 2 monitor and output, the same encoding as a channel's `monitor`.
    Q_PROPERTY(bool masterMonitorAvailable READ masterMonitorAvailable NOTIFY masterMonitorChanged)
    Q_PROPERTY(bool masterMonitor READ masterMonitor NOTIFY masterMonitorChanged)
    Q_PROPERTY(int masterMonitorMode READ masterMonitorMode NOTIFY masterMonitorChanged)
    Q_PROPERTY(QString masterMonitorLabel READ masterMonitorLabel NOTIFY masterMonitorChanged)
    Q_PROPERTY(QString masterMonitorStatus READ masterMonitorStatus NOTIFY masterMonitorChanged)
    // Master limiter readout (ferrous_audio_master_limiter; non-destructive, polled at the meter
    // rate). `limiterAvailable` is false on a DLL that predates the export: the LIMITER row is
    // then absent rather than faked.
    Q_PROPERTY(bool limiterAvailable READ limiterAvailable NOTIFY limiterChanged)
    Q_PROPERTY(double limiterThresholdDb READ limiterThresholdDb NOTIFY limiterChanged)
    Q_PROPERTY(double limiterReductionDb READ limiterReductionDb NOTIFY limiterChanged)
    Q_PROPERTY(double limiterReductionFraction READ limiterReductionFraction NOTIFY limiterChanged)
    Q_PROPERTY(QString limiterThresholdText READ limiterThresholdText NOTIFY limiterChanged)
    Q_PROPERTY(QString limiterReductionText READ limiterReductionText NOTIFY limiterChanged)
    Q_PROPERTY(QString limiterStatus READ limiterStatus NOTIFY limiterChanged)

    // ---- loudness (EBU R128, master and per strip) ------------------------
    Q_PROPERTY(bool loudnessAvailable READ loudnessAvailable NOTIFY loudnessChanged)
    Q_PROPERTY(double masterIntegrated READ masterIntegrated NOTIFY loudnessChanged)
    Q_PROPERTY(double masterShortTerm READ masterShortTerm NOTIFY loudnessChanged)
    Q_PROPERTY(double masterTruePeak READ masterTruePeak NOTIFY loudnessChanged)
    Q_PROPERTY(double masterLra READ masterLra NOTIFY loudnessChanged)
    Q_PROPERTY(bool masterIntegratedValid READ masterIntegratedValid NOTIFY loudnessChanged)
    Q_PROPERTY(bool masterShortTermValid READ masterShortTermValid NOTIFY loudnessChanged)
    Q_PROPERTY(bool masterTruePeakValid READ masterTruePeakValid NOTIFY loudnessChanged)
    Q_PROPERTY(bool masterLraValid READ masterLraValid NOTIFY loudnessChanged)
    Q_PROPERTY(QString masterIntegratedText READ masterIntegratedText NOTIFY loudnessChanged)
    Q_PROPERTY(QString masterShortTermText READ masterShortTermText NOTIFY loudnessChanged)
    Q_PROPERTY(QString masterTruePeakText READ masterTruePeakText NOTIFY loudnessChanged)
    Q_PROPERTY(QString masterLraText READ masterLraText NOTIFY loudnessChanged)
    Q_PROPERTY(bool loudnessStale READ loudnessStale NOTIFY loudnessChanged)
    Q_PROPERTY(QString loudnessAgeText READ loudnessAgeText NOTIFY loudnessChanged)
    Q_PROPERTY(QString loudnessStatus READ loudnessStatus NOTIFY loudnessChanged)
    // ---- user-facing loudness target + verdict (shell-only) ---------------
    // The target is a UI preference stored in the shell's QSettings; it never reaches the engine
    // or the ABI. `loudnessTargetPreset` is 0 streaming (-14), 1 broadcast (-23), 2 custom.
    // `loudnessState` is "onTarget" / "quiet" / "loud" / "unknown"; all the verdict properties
    // are derived from the existing master integrated/true-peak/LRA readings and go unknown until
    // the first non-stale measurement (never a fabricated verdict).
    Q_PROPERTY(int loudnessTarget READ loudnessTarget WRITE setLoudnessTarget
               NOTIFY loudnessTargetChanged)
    Q_PROPERTY(int loudnessTargetPreset READ loudnessTargetPreset WRITE setLoudnessTargetPreset
               NOTIFY loudnessTargetChanged)
    Q_PROPERTY(QString loudnessTargetLabel READ loudnessTargetLabel NOTIFY loudnessTargetChanged)
    Q_PROPERTY(QString loudnessState READ loudnessState NOTIFY loudnessChanged)
    Q_PROPERTY(double loudnessDelta READ loudnessDelta NOTIFY loudnessChanged)
    Q_PROPERTY(QString loudnessVerdictText READ loudnessVerdictText NOTIFY loudnessChanged)
    Q_PROPERTY(QString loudnessHint READ loudnessHint NOTIFY loudnessChanged)
    Q_PROPERTY(bool peaksClipping READ peaksClipping NOTIFY loudnessChanged)
    Q_PROPERTY(QString loudnessDetailsText READ loudnessDetailsText NOTIFY loudnessChanged)
    Q_PROPERTY(QString snapshotText READ snapshotText NOTIFY statusChanged)

public:
    enum Roles {
        IdRole = Qt::UserRole + 1,
        NameRole,
        KindRole,
        KindLabelRole,
        VolumeRole,
        VolumeDbRole,
        GainTextRole,
        MutedRole,
        ActiveRole,
        MonitorRole,
        MonitorLabelRole,
        TracksRole,
        TracksLabelRole,
        DelayMsRole,
        BufferedMsRole,
        PeakRole,
        RmsRole,
        HeldRole,
        PeakTextRole,
        HeldTextRole,
        SoloRole,
        SilencedBySoloRole,
        IntegratedRole,
        IntegratedValidRole,
        IntegratedTextRole,
    };
    Q_ENUM(Roles)

    // The three target presets the panel offers. The values are the ones QML sees through
    // `loudnessTargetPreset`.
    enum LoudnessTargetPreset {
        LoudnessTargetStreaming = 0,
        LoudnessTargetBroadcast = 1,
        LoudnessTargetCustom = 2,
    };
    Q_ENUM(LoudnessTargetPreset)

    explicit MixerBridge(EngineBridge *engine, QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    bool available() const;
    QString statusText() const { return m_statusText; }
    QString lastError() const { return m_lastError; }
    int meterHz() const { return m_meterHz; }
    int loudnessHz() const { return m_loudnessHz; }
    int stateHz() const { return m_stateHz; }
    int trackCount() const { return m_trackCount; }
    bool healthRowDemand() const { return m_healthRowDemand; }

    bool anySolo() const;
    QString soloStatus() const;
    bool soloFfiAvailable() const;

    QString selectedDevicesText() const { return m_selectedDevicesText; }
    QString selectedDesktopDevice() const { return m_selectedDesktopDevice; }
    QString selectedMicDevice() const { return m_selectedMicDevice; }
    QStringList outputDevices() const { return m_outputDevices; }
    QStringList inputDevices() const { return m_inputDevices; }
    QString devicesStatus() const { return m_devicesStatus; }
    bool devicePending() const { return m_devicePending; }
    QString devicePendingText() const;
    QString deviceResultText() const { return m_deviceResultText; }
    QString deviceError() const { return m_deviceError; }
    bool deviceFfiAvailable() const;

    double masterPeak() const { return m_masterPeak; }
    double masterRms() const { return m_masterRms; }
    double masterHeld() const { return m_masterHeld; }
    QString masterPeakText() const;
    QString masterRmsText() const;
    double masterVolumeDb() const { return m_masterVolumeDb; }
    QString masterGainText() const;
    bool masterVolumeFfiAvailable() const;
    bool masterMuted() const { return m_masterMuted; }

    bool masterMonitorAvailable() const;
    bool masterMonitor() const { return m_masterMonitorMode != 0; }
    int masterMonitorMode() const { return m_masterMonitorMode; }
    QString masterMonitorLabel() const;
    QString masterMonitorStatus() const;

    bool limiterAvailable() const;
    double limiterThresholdDb() const { return m_limiterThresholdDb; }
    double limiterReductionDb() const { return m_limiterReductionDb; }
    // 0..1 for the reduction bar: `limiterFullScaleDb` of reduction fills it.
    double limiterReductionFraction() const;
    QString limiterThresholdText() const;
    QString limiterReductionText() const;
    QString limiterStatus() const;

    bool loudnessAvailable() const;
    double masterIntegrated() const { return m_masterIntegrated; }
    double masterShortTerm() const { return m_masterShortTerm; }
    double masterTruePeak() const { return m_masterTruePeak; }
    double masterLra() const { return m_masterLra; }
    bool masterIntegratedValid() const { return (m_masterLoudness.valid & 1u) != 0; }
    bool masterShortTermValid() const { return (m_masterLoudness.valid & 2u) != 0; }
    bool masterTruePeakValid() const { return (m_masterLoudness.valid & 4u) != 0; }
    bool masterLraValid() const { return (m_masterLoudness.valid & 8u) != 0; }
    QString masterIntegratedText() const;
    QString masterShortTermText() const;
    QString masterTruePeakText() const;
    QString masterLraText() const;
    bool loudnessStale() const { return m_loudnessStale; }
    bool loudnessLive() const;
    QString loudnessAgeText() const;
    QString loudnessStatus() const;
    int loudnessTarget() const { return m_loudnessTarget; }
    int loudnessTargetPreset() const { return m_loudnessTargetPreset; }
    QString loudnessTargetLabel() const;
    QString loudnessState() const;
    double loudnessDelta() const;
    QString loudnessVerdictText() const;
    QString loudnessHint() const;
    bool peaksClipping() const;
    QString loudnessDetailsText() const;
    QString snapshotText() const { return m_snapshotText; }

    // Called by Main.qml when ApplicationWindow.active changes: 30 Hz focused,
    // 10 Hz unfocused.
    Q_INVOKABLE void setWindowActive(bool active);
    // Whether the Mixer dock is on screen. Meters and the 2 Hz state stop when it is not: 30 Hz
    // FFI snapshots + dataChanged for strip widgets nobody can see is pure waste. The loudness
    // poll also serves the status-bar health row, so it keeps running while that row is visible.
    Q_INVOKABLE void setDockVisible(bool visible);
    // The status bar's health row demand (docs/wip/ui-parity/STREAM-HEALTH.md §7). StatusBar is
    // the only caller: hiding the row (narrow or minimised window) withdraws the demand. It does
    // not start a second timer; it lets the existing 4 Hz loudness poll serve the row.
    Q_INVOKABLE void setHealthRowVisible(bool visible);
    // Loads the OS device lists on the worker thread (never the GUI thread).
    Q_INVOKABLE void refreshDevices();
    // Switches the live capture device. `target` is "desktop" (output loopback)
    // or "mic" (input); `label` is one of devices_json, or empty for the system
    // default. Runs on the worker thread; check devicePending.
    Q_INVOKABLE void setDevice(const QString &target, const QString &label);

    Q_INVOKABLE void setVolumeDb(const QString &id, double db);
    // Flush the debounced fader write now (QML calls this on release).
    Q_INVOKABLE void commitVolume(const QString &id);
    Q_INVOKABLE void setMuted(const QString &id, bool muted);
    Q_INVOKABLE void setMonitor(const QString &id, int mode);
    Q_INVOKABLE void setTracks(const QString &id, int mask);
    Q_INVOKABLE void setDelayMs(const QString &id, int delayMs);
    Q_INVOKABLE void setSolo(const QString &id, bool solo);
    Q_INVOKABLE void setMasterVolumeDb(double db);
    Q_INVOKABLE void commitMasterVolume();
    Q_INVOKABLE void setMasterMuted(bool muted);
    // Master monitor: 0 off, 1 monitor only, 2 monitor and output. `cycleMasterMonitor` steps the
    // ◉ key through the three states.
    Q_INVOKABLE void setMasterMonitorMode(int mode);
    Q_INVOKABLE void cycleMasterMonitor();
    Q_INVOKABLE void resetLoudness();
    // Loudness target (shell-only). `setLoudnessTarget` marks the preset Custom; the preset
    // setter applies the preset's LUFS value (-14 streaming, -23 broadcast) and leaves the
    // current target alone for Custom. Both persist to QSettings and re-emit loudnessChanged so
    // the verdict/state bindings refresh.
    Q_INVOKABLE void setLoudnessTarget(int lufs);
    Q_INVOKABLE void setLoudnessTargetPreset(int preset);
    Q_INVOKABLE void cycleLoudnessTargetPreset();

    Q_INVOKABLE QString channelIdAt(int row) const;
    Q_INVOKABLE double volumeDb(const QString &id) const;
    // Model-side solo state for one channel (verify hook).
    Q_INVOKABLE bool channelSolo(const QString &id) const;
    // True when another channel is soloed and this one is not.
    Q_INVOKABLE bool silencedBySolo(const QString &id) const;
    // Reads the slow state document and returns the channel volume in dB.
    // Non-destructive, so it is safe outside the meter timer (verify hook).
    Q_INVOKABLE double engineVolumeDb(const QString &id);
    // Reads `solo` for one channel from the state JSON (verify hook).
    Q_INVOKABLE bool engineSolo(const QString &id);
    // Reads `master_volume` from the state JSON, in dB (verify hook).
    Q_INVOKABLE double engineMasterVolumeDb();
    // Reads `master_monitor` from the state JSON (verify hook): 0/1/2, -1 when the field is
    // missing (a DLL that predates the master monitor).
    Q_INVOKABLE int engineMasterMonitorMode();
    // The limiter readout as one JSON object (verify hook).
    Q_INVOKABLE QString limiterReport();
    // Last `selected_devices` object as compact JSON (verify hook).
    Q_INVOKABLE QString selectedDevicesJson() const;
    Q_INVOKABLE QString channelReport() const;
    Q_INVOKABLE QString loudnessReport();
    // Loudness demand/freshness as one JSON object, including the gate's 16-combination
    // self-check (the unit-style check for this rule; verify hook).
    Q_INVOKABLE QString healthRowReport() const;
    // Evidence runs point the loudness target at an isolated INI, so a verify run never changes
    // the operator's target. Empty (the default) uses the shell's normal QSettings store.
    void setStoragePath(const QString &path);

signals:
    void statusChanged();
    void countChanged();
    void stateChanged();
    void soloChanged();
    void masterChanged();
    void masterVolumeChanged();
    void masterMuteChanged();
    void masterMonitorChanged();
    void limiterChanged();
    void loudnessChanged();
    void loudnessTargetChanged();
    void metersChanged();
    void devicesChanged();
    void deviceChanged();
    void meterRateChanged();
    void healthRowDemandChanged();

private:
    struct Row {
        QString id;
        QString name;
        int kind = 0;
        double volumeDb = 0.0;
        bool muted = false;
        bool solo = false;
        bool active = false;
        int monitor = 0;
        quint32 tracks = 0;
        quint32 delayMs = 0;
        double bufferedMs = 0.0;
        double peak = 0.0;
        double rms = 0.0;
        double held = 0.0;
        double integrated = -70.0;
        bool integratedValid = false;
    };

    void onEngineStatusChanged();
    void updateTimers();
    void onEngineEpochChanged();
    void pollMeters();
    void pollState();
    void pollLoudness();
    void onAudioDevices(const QString &json, const QString &error);
    void onAudioDeviceSwitchFinished(quint8 kind, const QString &id, bool ok, qint32 code,
                                     const QString &message);
    bool idsMatch(const QVector<FerrousAudioStrip> &strips) const;
    void rebuild(const QVector<FerrousAudioStrip> &strips);
    int indexOfId(const QString &id) const;
    int trackIndexForRow(int row) const;
    void flushVolumes();
    void setLastError(const QString &error);
    void updateStatus();
    void updateMeterInterval();
    // The two gates, kept as pure functions so the demand policy is one expression and can be
    // checked without an engine (see healthRowReport()).
    static bool meterPollWanted(bool engineReady, bool dockVisible);
    static bool loudnessPollWanted(bool engineReady, bool loudnessFfi, bool dockVisible,
                                   bool healthRowVisible);
    void refreshHealthRowDemand();
    void setMasterLevels(const FerrousAudioLevels &levels);
    void setMasterVolumeFromState(double linear);
    void setMasterMonitorFromState(int mode);
    void applyLimiterReading(const FerrousAudioMasterLimiter &reading);
    void clearLimiter();
    void resolveAudioExtras();
    void applyLoudnessRow(int row, const FerrousAudioLoudness &reading);
    void clearLoudness();
    bool loudnessMeasured() const;
    void loadLoudnessTarget();
    void saveLoudnessTarget();
    QString m_loudnessSettingsPath;
    void setDevicePending(bool pending, const QString &text = QString());
    static double toDb(double linear);
    static double toLinear(double db);
    static QString dbText(double db);
    static QString lufsText(double value, bool valid, const QString &unit);
    static QString kindLabel(int kind);

    EngineBridge *m_engine = nullptr;
    QVector<Row> m_rows;
    QVector<FerrousAudioStrip> m_strips;

    QTimer m_meterTimer;
    QTimer m_stateTimer;
    QTimer m_loudnessTimer;
    QTimer m_flushTimer;

    QHash<QString, float> m_pendingVolumes;
    QSet<QString> m_volumeOverride;
    bool m_masterVolumeOverride = false;
    float m_pendingMasterVolume = 1.0f;
    bool m_masterMuted = false;
    // Master monitor, mirrored from the 2 Hz state JSON (the engine is the source of truth).
    int m_masterMonitorMode = 0;
    bool m_masterMonitorInJson = false;
    // Master limiter: read at the meter rate from ferrous_audio_master_limiter (non-destructive).
    bool m_limiterEnabled = true;
    double m_limiterThresholdDb = -0.8;
    double m_limiterReductionDb = 0.0;
    // 12 dB of reduction fills the bar (docs/wip/ui-parity/AUDIO-MASTER-LIMITER.md).
    static constexpr double kLimiterFullScaleDb = 12.0;
    // The two audio exports this bridge resolves itself (the typed EngineBridge wrappers predate
    // them). Null on a DLL that has not shipped them yet: every dependent control hides.
    using AudioSetMasterMonitorFn = qint32 (*)(FerrousEngine *, quint8);
    using AudioMasterLimiterFn = qint32 (*)(FerrousEngine *, FerrousAudioMasterLimiter *);
    QLibrary *m_extraLibrary = nullptr;
    AudioSetMasterMonitorFn m_setMasterMonitor = nullptr;
    AudioMasterLimiterFn m_masterLimiter = nullptr;
    bool m_extrasResolved = false;
    bool m_windowActive = true;
    bool m_dockVisible = true;
    // The status bar's health-row request (raw) and its effective demand (engine + FFI gated).
    bool m_healthRowVisible = false;
    bool m_healthRowDemand = false;
    int m_meterHz = 30;
    int m_loudnessHz = 4;
    int m_stateHz = 2;
    bool m_devicesRequested = false;
    bool m_devicePending = false;

    int m_trackCount = 6;
    QString m_selectedDevicesText;
    QString m_selectedDevicesJson = QStringLiteral("{}");
    QString m_selectedDesktopDevice;
    QString m_selectedMicDevice;
    QStringList m_outputDevices;
    QStringList m_inputDevices;
    QString m_devicesStatus = QStringLiteral("devices not loaded");
    QString m_devicePendingText;
    QString m_deviceResultText;
    QString m_deviceError;
    double m_masterPeak = 0.0;
    double m_masterRms = 0.0;
    double m_masterHeld = 0.0;
    double m_masterVolumeDb = 0.0;
    FerrousAudioLoudness m_masterLoudness{};
    double m_masterIntegrated = -70.0;
    double m_masterShortTerm = -70.0;
    double m_masterTruePeak = -70.0;
    double m_masterLra = 0.0;
    bool m_loudnessStale = true;
    qint64 m_loudnessAgeMs = -1;
    // User-facing loudness target (LUFS) and its preset. Shell-only: persisted in QSettings,
    // never sent to the engine. 0 streaming, 1 broadcast, 2 custom.
    int m_loudnessTarget = -14;
    int m_loudnessTargetPreset = 0;
    static constexpr int kStreamingTargetLufs = -14;
    static constexpr int kBroadcastTargetLufs = -23;
    static constexpr int kMinLoudnessTargetLufs = -40;
    static constexpr int kMaxLoudnessTargetLufs = -5;
    // |integrated - target| within this band reads "On target" (one LU of headroom for the
    // integrator's own tolerance).
    static constexpr double kOnTargetToleranceLu = 1.0;
    // True peak above this reads as clipping (dBTP).
    static constexpr double kPeaksClipDbtp = -1.0;
    QString m_statusText;
    QString m_lastError;
    QString m_snapshotText;
    quint64 m_engineEpoch = 0;
};
