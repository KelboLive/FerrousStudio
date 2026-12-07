#pragma once

#include <QAbstractListModel>
#include <QHash>
#include <QJsonArray>
#include <QObject>
#include <QSet>
#include <QSettings>
#include <QString>
#include <QStringList>
#include <QTimer>
#include <QVariantList>
#include <QVariantMap>
#include <QVector>

#include <array>

class EngineBridge;
class QJsonObject;

// One group's readouts for the Stats dock. Rows are a fixed catalog created
// once; a 250 ms poll updates only the roles that changed, so QML delegates are
// never rebuilt and the "Choose stats" popup keeps its checkboxes in place.
class StatRowModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        StatIdRole = Qt::UserRole + 1,
        LabelRole,
        ValueRole,
        UnitRole,
        StatusRole,
        NoteRole,
        ProgressRole,
        ShownRole,
    };
    Q_ENUM(Roles)

    explicit StatRowModel(QString group, QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    QString group() const { return m_group; }
    void addRow(const QString &id, const QString &label);
    // Returns true when a visible role actually changed.
    bool setRow(const QString &id, const QString &value, const QString &unit,
                const QString &status, double progress, const QString &note);
    bool setText(const QString &id, const QString &value, const QString &unit,
                 const QString &note = QString());
    void clearValues();
    bool isVisible(const QString &id) const;
    bool setVisible(const QString &id, bool visible);
    bool anyVisible() const;
    QStringList ids() const;
    QStringList hiddenIds() const;

signals:
    void visibilityChanged();

private:
    struct Row {
        QString id;
        QString label;
        QString value;
        QString unit;
        QString status;
        QString note;
        double progress = -1.0;
        bool shown = true;
    };

    int indexOf(const QString &id) const;

    QString m_group;
    QVector<Row> m_rows;
    QHash<QString, int> m_index;
};

// The five groups, in the order the Stats dock lays them out. Each entry is
// one vertical column of readouts, so a 2-4 column reflow keeps every group
// together instead of interleaving its rows across columns.
class StatGroupModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        TitleRole = Qt::UserRole + 1,
        RowsRole,
        GroupShownRole,
    };
    Q_ENUM(Roles)

    explicit StatGroupModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void addGroup(StatRowModel *rows);
    void refreshVisibility();

private:
    struct Group {
        QString title;
        StatRowModel *rows = nullptr;
        bool shown = true;
    };
    QVector<Group> m_groups;
};

// Output table rows: the four outputs, every stream destination and every
// Ferrous Link sender. The model resets only when the row id set changes;
// otherwise values update in place (a bitrate counter never rebuilds a cell).
class OutputRowModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        RowIdRole = Qt::UserRole + 1,
        LabelRole,
        KindRole,
        StateRole,
        StateTextRole,
        TimeTextRole,
        BitrateTextRole,
        SkippedTextRole,
        SpeedTextRole,
        ActiveRole,
        ErrorTextRole,
    };
    Q_ENUM(Roles)

    struct Row {
        QString id;
        QString label;
        QString kind;
        QString state;
        QString stateText;
        QString timeText;
        QString bitrateText;
        QString skippedText;
        QString speedText;
        bool active = false;
        QString errorText;
    };

    explicit OutputRowModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void setRows(const QVector<Row> &rows);
    int count() const { return m_rows.size(); }
    // The live output's own bitrate string (the same text the outputs table
    // shows). Empty when nothing is running. The preview header's rate chip
    // reads this so it can show the mockup's "60.0 fps · 14.2 Mbps" honestly.
    QString activeBitrateText() const;

private:
    QVector<Row> m_rows;
};

// One Ferrous Link sender card in the Link dock. The runtime entries come from
// `ferrous_outputs_get_json`'s `link` array; target/codec/fps are the saved
// `settings.links` values joined by name (configuration, not a runtime
// measurement). Rows update in place until the (name, port) set changes.
class LinkSenderModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        SenderIdRole = Qt::UserRole + 1,
        SenderNameRole,
        EndpointRole,
        TargetRole,
        CodecRole,
        FpsRole,
        BitrateRole,
        ClientsRole,
        DroppedRole,
        SkippedRole,
        SenderStateRole,
        SenderActiveRole,
    };
    Q_ENUM(Roles)

    struct Row {
        QString id;
        QString name;
        QString endpoint;
        QString target;
        QString codec;
        QString fps;
        QString bitrate;
        QString clients;
        QString dropped;
        QString skipped;
        QString stateText;
        bool active = false;
    };

    explicit LinkSenderModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void setRows(const QVector<Row> &rows);
    int count() const { return m_rows.size(); }
    const QVector<Row> &rows() const { return m_rows; }

private:
    QVector<Row> m_rows;
};

// One Ferrous Link receiver card: the `role:"receiver"` entries in the same
// outputs snapshot. The quality numbers are the link crate's `LinkQuality`;
// formatted strings keep the per-mille units honest (‰) and say "no data" when
// `samples == 0` or `decodes == 0` instead of printing a perfect-zero row.
// `state`/`stateText`/`errorText`/`rateText` are the live session state
// (`connected`, the receiver's error, fps/kbps/RTT/latency); the quality window
// survives a disconnect, so the card must show both.
class LinkReceiverModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        ReceiverIdRole = Qt::UserRole + 1,
        ReceiverNameRole,
        SenderRole,
        HealthRole,
        HealthTextRole,
        JitterP95Role,
        JitterStdRole,
        LossPermilleRole,
        LatePermilleRole,
        DecodeP50Role,
        DecodeP95Role,
        DecodeP99Role,
        ReorderedRole,
        WindowMsRole,
        SamplesRole,
        DisplayedRole,
        DecodesRole,
        HasDataRole,
        JitterTextRole,
        RatesTextRole,
        DecodeTextRole,
        WindowTextRole,
        // Live session state (from `ReceiverStats`), not part of the quality window.
        StateRole,
        StateTextRole,
        ErrorTextRole,
        RateTextRole,
    };
    Q_ENUM(Roles)

    struct Row {
        QString id;
        QString name;
        QString sender;
        double jitterP95 = 0.0;
        double jitterStd = 0.0;
        int lossPermille = 0;
        int latePermille = 0;
        double decodeP50 = 0.0;
        double decodeP95 = 0.0;
        double decodeP99 = 0.0;
        quint64 reordered = 0;
        double windowMs = 0.0;
        int samples = 0;
        int displayed = 0;
        int decodes = 0;
        bool hasData = false;
        QString health;
        QString healthText;
        QString jitterText;
        QString ratesText;
        QString decodeText;
        QString windowText;
        // `live` (connected), `error` (the receiver has a session error) or `offline`
        // (no session: connecting or retrying). The quality window above may be stale.
        QString state;
        QString stateText;
        QString errorText;
        QString rateText;
    };

    explicit LinkReceiverModel(QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void setRows(const QVector<Row> &rows);
    void clearWindows(const QString &idOrName);
    int count() const { return m_rows.size(); }
    const QVector<Row> &rows() const { return m_rows; }

private:
    QVector<Row> m_rows;
};

// Per-frame work of one pipeline stage. Rows are a fixed catalog updated in
// place; `ranked` models additionally carry the cost rank (1 = most work) and
// are reordered only when the ranking actually changes, not on every sample.
class StageCostModel final : public QAbstractListModel
{
    Q_OBJECT

public:
    enum Roles {
        StageIdRole = Qt::UserRole + 1,
        LabelRole,
        PerFrameRole,
        TextRole,
        ShareRole,
        RankRole,
    };
    Q_ENUM(Roles)

    struct Row {
        QString id;
        QString label;
        double perFrame = 0.0;
        double share = 0.0;
        int rank = 0;
    };

    explicit StageCostModel(bool ranked, QObject *parent = nullptr);

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void setStages(const QVector<Row> &rows);
    const QVector<Row> &rows() const { return m_rows; }

private:
    bool m_ranked = false;
    QVector<Row> m_rows;
};

// Stats + Performance bridge.
//
// Sampling policy (binding for this panel):
//   * One 250 ms QTimer, and only while at least one of the Stats/Performance
//     docks is open (`setDockVisible`). KDDW's QML frontend exposes `isOpen`
//     but not per-tab visibility, so an open-but-background tab keeps the timer
//     running; closing both docks stops it and leaves no timer active.
//   * The first dock to open turns the engine's 1 Hz system sampler on with
//     `ferrous_engine_set_system_monitor(true)`; the last to close turns it
//     off. FERROUS_E_BUSY (a synchronous command owns the engine) is not an
//     error: the request is retried on the next tick.
//   * `ferrous_engine_stats_json` is polled every tick. A `"state":"busy"`
//     snapshot keeps the last good sample and marks it stale; nothing blocks.
//   * `ferrous_outputs_get_json` is polled at 1 Hz (every fourth tick), never
//     at 4 Hz.
//
// The ring holds 120 samples (30 s at 250 ms) of fps, frame interval,
// render/worst/GPU/wait times, GPU stalls, lagged frames, system/process CPU
// and GPU, VRAM and the per-frame deltas of the pipeline work counters.
class StatsBridge final : public QObject
{
    Q_OBJECT

    Q_PROPERTY(bool available READ available NOTIFY statusChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY statusChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY statusChanged)
    // The 250 ms poll is running (at least one dock open and the engine ready).
    Q_PROPERTY(bool sampling READ sampling NOTIFY samplingChanged)
    // The engine's 1 Hz system/GPU/process sampler is on.
    Q_PROPERTY(bool monitorActive READ monitorActive NOTIFY samplingChanged)
    // GPU pass timestamp collection is on. Turned on with the first Stats or
    // Performance dock and off with the last, next to the system sampler; the
    // `gpu_ms` readout is only "n/a (timestamps off)" while this is false.
    Q_PROPERTY(bool gpuTimestamps READ gpuTimestamps NOTIFY samplingChanged)
    // True when the loaded ferrous_ffi.dll exports the GPU timestamp toggle
    // (an older DLL leaves the readout n/a and the toggle is skipped).
    Q_PROPERTY(bool gpuTimestampsAvailable READ gpuTimestampsAvailable NOTIFY samplingChanged)
    // App bar chips. -1 = no data (no sample yet): the bar shows a dash, never a 0.
    Q_PROPERTY(double engineFps READ engineFps NOTIFY sampleUpdated)
    Q_PROPERTY(double encoderDroppedFrames READ encoderDroppedFrames NOTIFY sampleUpdated)
    Q_PROPERTY(bool stale READ stale NOTIFY sampleUpdated)
    Q_PROPERTY(QString sampleState READ sampleState NOTIFY sampleUpdated)
    Q_PROPERTY(int pollMs READ pollMs CONSTANT)
    Q_PROPERTY(int capacity READ capacity CONSTANT)
    Q_PROPERTY(int sampleCount READ sampleCount NOTIFY sampleUpdated)
    Q_PROPERTY(bool stageWork READ stageWork NOTIFY sampleUpdated)
    Q_PROPERTY(int columns READ columns NOTIFY columnsChanged)
    Q_PROPERTY(QStringList visibleStats READ visibleStats NOTIFY visibleStatsChanged)
    Q_PROPERTY(QString statsSummaryText READ statsSummaryText NOTIFY sampleUpdated)
    // The live output's bitrate text (record/stream/replay/vcam), "" when idle.
    // Same string the outputs table draws; no extra sampling.
    Q_PROPERTY(QString activeOutputBitrateText READ activeOutputBitrateText NOTIFY sampleUpdated)

    // QML-facing models (constant objects; values change in place).
    Q_PROPERTY(QObject *statRows READ statRows CONSTANT)
    Q_PROPERTY(QObject *outputRows READ outputRows CONSTANT)
    // Ferrous Link dock: senders from the outputs snapshot (joined with the
    // saved link settings for target/codec/fps) and running receiver quality.
    Q_PROPERTY(QObject *linkSenders READ linkSenders CONSTANT)
    Q_PROPERTY(QObject *linkReceivers READ linkReceivers CONSTANT)
    Q_PROPERTY(int linkSenderCount READ linkSenderCount NOTIFY linkChanged)
    Q_PROPERTY(int linkReceiverCount READ linkReceiverCount NOTIFY linkChanged)
    Q_PROPERTY(QString linkSummaryText READ linkSummaryText NOTIFY linkChanged)
    Q_PROPERTY(QString lastLinkResetText READ lastLinkResetText NOTIFY linkChanged)
    Q_PROPERTY(QString linkHealthThresholdsText READ linkHealthThresholdsText CONSTANT)

    // Performance dock data.
    Q_PROPERTY(QVariantList graphSeries READ graphSeries NOTIFY graphSeriesChanged)
    Q_PROPERTY(QObject *stageCosts READ stageCosts CONSTANT)
    Q_PROPERTY(QObject *topStages READ topStages CONSTANT)
    Q_PROPERTY(QVariantMap encoderInfo READ encoderInfo NOTIFY sampleUpdated)

public:
    explicit StatsBridge(EngineBridge *engine, QObject *parent = nullptr);
    ~StatsBridge() override;

    bool available() const;
    QString statusText() const { return m_statusText; }
    QString detail() const;
    QString lastError() const { return m_lastError; }
    bool sampling() const { return m_sampleTimer.isActive(); }
    bool monitorActive() const { return m_monitorApplied; }
    bool gpuTimestamps() const { return m_gpuTimestampsApplied; }
    bool gpuTimestampsAvailable() const;
    double engineFps() const { return m_haveSample ? m_latest.fps : -1.0; }
    double encoderDroppedFrames() const
    {
        return m_haveSample ? static_cast<double>(m_latest.encoderDrops) : -1.0;
    }
    bool stale() const { return m_stale; }
    QString sampleState() const { return m_sampleState; }
    int pollMs() const { return kPollMs; }
    int capacity() const { return kCapacity; }
    int sampleCount() const { return m_count; }
    bool stageWork() const;
    int columns() const { return m_columns; }
    QStringList visibleStats() const;
    QString statsSummaryText() const;
    QString activeOutputBitrateText() const;

    QObject *statRows() const { return m_groups; }
    QObject *outputRows() const { return m_outputs; }

    QObject *linkSenders() const { return m_linkSenders; }
    QObject *linkReceivers() const { return m_linkReceivers; }
    int linkSenderCount() const;
    int linkReceiverCount() const;
    QString linkSummaryText() const;
    QString lastLinkResetText() const { return m_lastLinkResetText; }
    QString linkHealthThresholdsText() const;

    QVariantList graphSeries() const { return m_graphSeries; }
    QObject *stageCosts() const { return m_stageCosts; }
    QObject *topStages() const { return m_topStages; }
    QVariantMap encoderInfo() const { return m_encoderInfo; }

    // Dock gating (Main.qml forwards KDDW's isOpen for the two docks).
    Q_INVOKABLE void setDockVisible(const QString &id, bool visible);
    Q_INVOKABLE bool isDockVisible(const QString &id) const;

    // Column reflow: 1-4 columns at 300 px, as the egui Stats dock did.
    Q_INVOKABLE void setPanelWidth(double width);

    // Persisted "Choose stats" visibility (QSettings `stats/hidden`).
    Q_INVOKABLE void setVisible(const QString &id, bool visible);
    Q_INVOKABLE bool isVisible(const QString &id) const;
    Q_INVOKABLE void setAllVisible(bool visible);
    // Re-reads the hidden list from a fresh QSettings (verify evidence).
    Q_INVOKABLE void reloadVisibility();
    // QSettings file used by evidence runs; empty means the app's native store.
    Q_INVOKABLE QString settingsPath() const;
    void setStoragePath(const QString &iniPath);

    // ---- Ferrous Link dock ------------------------------------------------
    // Joins the saved `settings.links` values (target, codec, fps) onto the
    // running sender entries. One settings read per panel open/engine epoch,
    // never a timer; the runtime numbers keep the 1 Hz outputs cadence.
    Q_INVOKABLE void refreshLinkSettings();
    // Forgets one receiver's quality window. `sourceId` is preferred and the
    // name is the fallback, exactly like ferrous_link_quality_reset.
    Q_INVOKABLE bool resetLinkQuality(const QString &sourceId, const QString &name);
    // --verify only: install a fixture for the `link` array (and optionally the
    // saved `links` settings) through the same parser, so the empty/no-data/
    // reset/removed-receiver states are provable on a machine with no Link
    // peer. A bare array is the outputs `link` array; an object is
    // `{ "links": [...], "link": [...] }`. Never called by the normal shell.
    Q_INVOKABLE void setLinkFixtureJson(const QString &json);
    Q_INVOKABLE void clearLinkFixture();
    Q_INVOKABLE QString linkReport();
    Q_INVOKABLE int linkResetCalls() const { return m_linkResetCalls; }

    // Verify/diagnostic helpers.
    Q_INVOKABLE QString verifyReport();
    Q_INVOKABLE QString visibilityReport();
    Q_INVOKABLE QString deltaReport();
    // Top three stages by per-frame work, for the verify log.
    Q_INVOKABLE QString stageReport();
    Q_INVOKABLE int seriesCount() const;
    Q_INVOKABLE int seriesLength() const;

    static constexpr int kPollMs = 250;
    static constexpr int kCapacity = 120;

signals:
    void statusChanged();
    void samplingChanged();
    void sampleUpdated();
    void graphSeriesChanged();
    void columnsChanged();
    void visibleStatsChanged();
    void linkChanged();

private:
    struct Sample {
        double fps = 0.0;
        double frameIntervalMs = 0.0;
        double renderMs = 0.0;
        double maxFrameMs = 0.0;
        double gpuMs = -1.0;
        double gpuWaitMs = 0.0;
        quint64 gpuStalls = 0;
        quint64 laggedFrames = 0;
        quint64 skippedFrames = 0;
        quint64 frames = 0;
        double sysCpu = -1.0;
        double procCpu = -1.0;
        double procGpu = -1.0;
        double sysGpu = -1.0;
        double vramUsed = -1.0;
        double procVram = -1.0;
        double sysMemUsed = -1.0;
        double sysMemTotal = -1.0;
        double procMemBytes = -1.0;
        double diskFree = -1.0;
        double cores = 0.0;
        double composePerFrame = 0.0;
        double filterPerFrame = 0.0;
        double nv12PerFrame = 0.0;
        double copiesPerFrame = 0.0;
        double readbacksPerFrame = 0.0;
        double vpBlitsPerFrame = 0.0;
        double encodeSubmitsPerFrame = 0.0;
        double repeatsPerFrame = 0.0;
        double skipsPerFrame = 0.0;
        double encoderConversionsPerFrame = 0.0;
        quint64 encoderSessions = 0;
        quint64 encoderGroups = 0;
        quint64 encoderConsumers = 0;
        quint64 encoderDrops = 0;
        quint64 vramEncoder = 0;
        quint64 vramNv12 = 0;
        quint64 vramSpare = 0;
        quint64 vramTotal = 0;
        bool systemPresent = false;
        bool gpuValid = false;
        bool gpuTimestamps = false;
    };

    struct PipelineRaw {
        bool valid = false;
        quint64 frames = 0;
        quint64 compose = 0;
        quint64 filter = 0;
        quint64 nv12 = 0;
        quint64 copies = 0;
        quint64 readbacks = 0;
        quint64 vpBlits = 0;
        quint64 encodeSubmits = 0;
        quint64 repeats = 0;
        quint64 skips = 0;
        quint64 conversions = 0;
    };

    struct Destination {
        QString name;
        bool live = false;
        bool reconnecting = false;
        double kbps = 0.0;
        quint64 skipped = 0;
    };

    struct OutputSlot {
        QString state = QStringLiteral("stopped");
        bool active = false;
        bool reconnecting = false;
        bool connected = false;
        double elapsedSecs = 0.0;
        quint64 frames = 0;
        quint64 skipped = 0;
        double bitrateKbps = 0.0;
        double speed = 0.0;
        QString path;
        QString error;
    };

    struct LinkSlot {
        QString name;
        int port = 0;
        quint64 clients = 0;
        quint64 dropped = 0;
        quint64 skipped = 0;
        double kbps = 0.0;
    };

    // The saved configuration joined by sender name: target, codec and fps are
    // not in the runtime snapshot, so they come from settings.links.
    struct LinkConfig {
        QString name;
        QString target;
        QString codec;
        QString fps;
    };

    void onEngineStatusChanged();
    void updateSampling();
    void applyMonitorRequest();
    void applyGpuTimestampRequest();
    void poll();
    void pollOutputs();
    void parseStats(const QJsonObject &root);
    void parseOutputs(const QJsonObject &root);
    void parseLinkEntries(const QJsonArray &entries);
    void parseLinkConfigs(const QJsonArray &links);
    void updateLinkRows();
    void pushSample(const Sample &sample);
    void updateStatRows();
    void updateOutputRows();
    void rebuildSeries();
    void rebuildStageCosts();
    void setStale(bool stale, const QString &state);
    void setLastError(const QString &error);
    void updateStatus();
    void resetSamples();
    StatRowModel *modelForId(const QString &id) const;
    const Sample &sampleAt(int index) const;
    void loadVisibility();
    void persistVisibility();
    void applyHidden(const QStringList &hidden);
    QSettings *makeSettings() const;

    static Sample sampleFromJson(const QJsonObject &root, const PipelineRaw *previous,
                                 PipelineRaw *outRaw);
    static QString formatBytes(double bytes);
    static QString formatCount(quint64 value);
    static QString stateText(const QString &state);
    static QString linkHealth(const LinkReceiverModel::Row &row);
    static QString linkHealthText(const QString &health);

    EngineBridge *m_engine = nullptr;
    QTimer m_sampleTimer;
    quint64 m_engineEpoch = 0;
    int m_tick = 0;

    StatGroupModel *m_groups = nullptr;
    StatRowModel *m_renderingRows = nullptr;
    StatRowModel *m_studioRows = nullptr;
    StatRowModel *m_systemRows = nullptr;
    StatRowModel *m_encoderRows = nullptr;
    StatRowModel *m_outputStatRows = nullptr;
    OutputRowModel *m_outputs = nullptr;
    LinkSenderModel *m_linkSenders = nullptr;
    LinkReceiverModel *m_linkReceivers = nullptr;

    QSet<QString> m_visibleDocks;
    bool m_monitorDesired = false;
    bool m_monitorApplied = false;
    bool m_monitorBusyLogged = false;
    bool m_gpuTimestampsDesired = false;
    bool m_gpuTimestampsApplied = false;
    bool m_gpuTimestampsBusyLogged = false;
    bool m_gpuTimestampsMissingLogged = false;
    bool m_stale = false;
    QString m_sampleState = QStringLiteral("idle");
    QString m_statusText;
    QString m_lastError;
    int m_columns = 1;
    int m_lastJsonBytes = 0;

    std::array<Sample, kCapacity> m_ring{};
    int m_head = 0;
    int m_count = 0;

    PipelineRaw m_prevPipeline;
    bool m_haveSample = false;
    Sample m_latest;

    QVector<Destination> m_destinations;
    QString m_engineState;
    QHash<QString, OutputSlot> m_outputSlots;
    QVector<LinkSlot> m_links;
    QHash<QString, LinkConfig> m_linkConfigs;
    QJsonArray m_linkFixture;
    bool m_linkFixtureActive = false;
    bool m_linkSettingsFixtureActive = false;
    QString m_lastLinkResetText;
    int m_linkResetCalls = 0;

    QVariantList m_graphSeries;
    StageCostModel *m_stageCosts = nullptr;
    StageCostModel *m_topStages = nullptr;
    QVariantMap m_encoderInfo;

    QString m_storagePath;
    QStringList m_hidden;
    bool m_applyHiddenGuard = false;
};
