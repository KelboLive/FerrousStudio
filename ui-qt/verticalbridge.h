#pragma once

#include <QHash>
#include <QJsonArray>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QPair>
#include <QString>
#include <QVariantList>
#include <QVariantMap>

#include <functional>

#include <ferrous_vertical.h>

class EngineBridge;

// Qt binding for `ferrous_vertical_ffi.dll`: the vertical canvas editor.
//
// The crate is the opinion (presets, default placements, the plan, validation)
// and the engine is the renderer. This bridge never computes a placement: the
// editor's starting point is `ferrous_vertical_plan_json(scene, w, h)`, every
// edit is validated by `ferrous_vertical_validate_json`, and the preview boxes
// are only a projection of the scene's own `vertical` placements (labelled
// schematic; the shell does not open or draw a vertical canvas).
//
// Persistence (verified, not assumed):
//
//   * `ferrous_core::scene::Scene` owns `vertical: Vec<VerticalPlacement>`
//     (`#[serde(default, skip_serializing_if = "Vec::is_empty")]`), i.e. a
//     per-scene array of `{ item_id, visible, transform }` (scene.rs:791-860).
//     The FFI has no per-item vertical setter, so the array is written through
//     `ferrous_engine_set_collection` with the edited collection document
//     (`EngineBridge::setCollectionJson`), one write, then read back from
//     `ferrous_engine_collection_json` and compared field by field before the
//     editor reports success.
//   * Nothing is written when validation finds an error, when the active scene
//     changed since the plan was built, or when the read-back disagrees.
//
// Every returned `char *` is released with `ferrous_vertical_string_free`;
// `ferrous_vertical_last_error()` is thread-local and never freed.
class VerticalBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY stateChanged)
    Q_PROPERTY(QString status READ status NOTIFY stateChanged)

    // ---- scene and canvas -------------------------------------------------
    Q_PROPERTY(QString sceneName READ sceneName NOTIFY planChanged)
    Q_PROPERTY(int sceneIndex READ sceneIndex NOTIFY planChanged)
    Q_PROPERTY(int mainWidth READ mainWidth NOTIFY planChanged)
    Q_PROPERTY(int mainHeight READ mainHeight NOTIFY planChanged)
    Q_PROPERTY(QVariantList presets READ presets NOTIFY presetsChanged)
    // The four named presets (the crate's portrait-custom entry is excluded;
    // a custom size is set through setCanvasSize()).
    Q_PROPERTY(QVariantList canvasPresets READ canvasPresets NOTIFY presetsChanged)
    Q_PROPERTY(QString presetId READ presetId NOTIFY canvasChanged)
    Q_PROPERTY(QString presetLabel READ presetLabel NOTIFY canvasChanged)
    Q_PROPERTY(int canvasWidth READ canvasWidth NOTIFY canvasChanged)
    Q_PROPERTY(int canvasHeight READ canvasHeight NOTIFY canvasChanged)
    Q_PROPERTY(QString aspectText READ aspectText NOTIFY canvasChanged)
    Q_PROPERTY(QString mode READ mode NOTIFY canvasChanged)
    Q_PROPERTY(int safeTop READ safeTop NOTIFY canvasChanged)
    Q_PROPERTY(int safeBottom READ safeBottom NOTIFY canvasChanged)
    Q_PROPERTY(bool safeAreaVisible READ safeAreaVisible NOTIFY safeAreaChanged)
    Q_PROPERTY(QString safeAreaNote READ safeAreaNote NOTIFY canvasChanged)

    // ---- editable placements ---------------------------------------------
    // One row per placement: itemId, name, role, origin, behaviour, visible,
    // hasSize, sourceWidth/Height, x, y, scaleX, scaleY, rotation, opacity,
    // crop[4], width/height (canvas px), visibleFraction, offCanvas,
    // hiddenReason, dirty.
    Q_PROPERTY(QVariantList placements READ placements NOTIFY placementsChanged)
    Q_PROPERTY(int placementCount READ placementCount NOTIFY placementsChanged)
    Q_PROPERTY(bool dirty READ dirty NOTIFY placementsChanged)
    Q_PROPERTY(bool canApply READ canApply NOTIFY placementsChanged)
    Q_PROPERTY(QVariantList planNotes READ planNotes NOTIFY planChanged)
    Q_PROPERTY(QVariantList skipped READ skipped NOTIFY planChanged)

    // ---- validation -------------------------------------------------------
    Q_PROPERTY(bool valid READ valid NOTIFY validationChanged)
    Q_PROPERTY(QVariantList errors READ errors NOTIFY validationChanged)
    Q_PROPERTY(QVariantList warnings READ warnings NOTIFY validationChanged)
    Q_PROPERTY(int errorCount READ errorCount NOTIFY validationChanged)
    Q_PROPERTY(int warningCount READ warningCount NOTIFY validationChanged)
    Q_PROPERTY(QString applyStatus READ applyStatus NOTIFY applyStatusChanged)

public:
    explicit VerticalBridge(EngineBridge *engine, QObject *parent = nullptr);
    ~VerticalBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }
    QString lastError() const { return m_lastError; }
    QString status() const { return m_status; }

    QString sceneName() const { return m_sceneName; }
    int sceneIndex() const { return m_sceneIndex; }
    int mainWidth() const { return m_mainWidth; }
    int mainHeight() const { return m_mainHeight; }
    QVariantList presets() const { return m_presets; }
    QVariantList canvasPresets() const { return m_canvasPresets; }
    QString presetId() const { return m_presetId; }
    QString presetLabel() const;
    int canvasWidth() const { return m_canvasWidth; }
    int canvasHeight() const { return m_canvasHeight; }
    QString aspectText() const;
    QString mode() const { return m_mode; }
    int safeTop() const { return m_safeTop; }
    int safeBottom() const { return m_safeBottom; }
    bool safeAreaVisible() const { return m_safeAreaVisible; }
    QString safeAreaNote() const;

    QVariantList placements() const { return m_rows; }
    int placementCount() const { return m_placements.size(); }
    bool dirty() const { return m_dirty; }
    bool canApply() const;
    QVariantList planNotes() const { return m_planNotes; }
    QVariantList skipped() const { return m_skipped; }

    bool valid() const { return m_valid; }
    QVariantList errors() const { return m_errors; }
    QVariantList warnings() const { return m_warnings; }
    int errorCount() const { return m_errors.size(); }
    int warningCount() const { return m_warnings.size(); }
    QString applyStatus() const { return m_applyStatus; }

    // Re-plan from the engine's current collection: the editor's starting
    // point. Also the panel's "Revert" (discards local edits) and its refresh
    // when the active scene changes.
    Q_INVOKABLE bool reload();

    // Canvas: `id` is one of the crate's preset ids. A size is clamped to
    // 144..16384 and rounded to even (the crate's custom-entry constraints).
    Q_INVOKABLE bool setPreset(const QString &id);
    Q_INVOKABLE bool setCanvasSize(int width, int height);

    // Mapping mode used for placements the scene does not have yet. Switching
    // it re-plans (a placement the scene already has is kept).
    Q_INVOKABLE void setMode(const QString &mode);
    Q_INVOKABLE void setSafeAreaVisible(bool visible);

    // Reset to the defaults of the current mode: every placement (or one
    // source) takes `ferrous_vertical_defaults_json`. Deliberately marks the
    // editor dirty; Apply still decides.
    Q_INVOKABLE bool resetToMode();
    Q_INVOKABLE bool resetPlacement(qulonglong itemId);

    // Edits. Values are stored in the placement's own Transform; crop,
    // rotation, opacity, resampling and blend are carried over untouched.
    Q_INVOKABLE bool setPlacementPosition(qulonglong itemId, double x, double y);
    Q_INVOKABLE bool setPlacementScale(qulonglong itemId, double scaleX, double scaleY);
    Q_INVOKABLE bool setPlacementRotation(qulonglong itemId, double degrees);
    Q_INVOKABLE bool setPlacementCrop(qulonglong itemId, int left, int top, int right,
                                      int bottom);
    Q_INVOKABLE bool setPlacementVisible(qulonglong itemId, bool visible);

    // Write the edited `vertical` array into the active scene through
    // ferrous_engine_set_collection, then confirm it from the collection the
    // engine reads back. Returns false (and keeps the edits) when the write is
    // refused, queued, or not visible on re-read.
    Q_INVOKABLE bool apply();

    // Current/engine document for one placement (verify evidence).
    Q_INVOKABLE QString placementJson(qulonglong itemId) const;
    Q_INVOKABLE QString persistedPlacementJson(qulonglong itemId) const;

    // One compact JSON object for the verify log.
    Q_INVOKABLE QString report() const;

signals:
    void stateChanged();
    void planChanged();
    void canvasChanged();
    void safeAreaChanged();
    void placementsChanged();
    void validationChanged();
    void applyStatusChanged();
    void presetsChanged();

private:
    using AbiVersionFn = quint32 (*)();
    using VersionStringFn = const char *(*)();
    using LastErrorFn = const char *(*)();
    using StringFreeFn = void (*)(char *);
    using PresetsFn = qint32 (*)(char **);
    using DefaultsFn = qint32 (*)(const char *, quint32, quint32, const char *, char **);
    using ValidateFn = qint32 (*)(const char *, quint32, quint32, char **);
    using PlanFn = qint32 (*)(const char *, quint32, quint32, char **);

    void loadLibrary();
    bool adoptPresets();
    bool readEngineScene();
    bool recomputePlan();
    bool applyDefaults(const QJsonObject &defaults);
    bool validateDocument();
    void rebuildRows();
    void refreshDerived();
    void setStatus(const QString &status, const QString &error = QString());
    void setApplyStatus(const QString &status);
    QString documentText(const QJsonObject &document) const;
    QString takeLastError() const;
    bool callJson(const char *label, const std::function<qint32(char **)> &call,
                  QJsonObject *out);
    QJsonObject sceneDocument(const QJsonArray &placements) const;
    QJsonObject placementById(const QJsonArray &placements, qulonglong id) const;
    int placementIndex(qulonglong id) const;
    bool patchTransform(qulonglong itemId,
                        const std::function<void(QJsonObject &)> &patch);
    QVariantMap rowFor(const QJsonObject &placement) const;
    void readVideoSettings(const QJsonObject &collection);
    void rebuildPresetLabels();
    void onEngineCollectionChanged();

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    QString m_lastError;
    QString m_status;
    QString m_applyStatus;
    bool m_abiOk = false;

    AbiVersionFn m_abiVersion = nullptr;
    VersionStringFn m_versionStringFn = nullptr;
    LastErrorFn m_lastErrorFn = nullptr;
    StringFreeFn m_stringFree = nullptr;
    PresetsFn m_presetsFn = nullptr;
    DefaultsFn m_defaultsFn = nullptr;
    ValidateFn m_validateFn = nullptr;
    PlanFn m_planFn = nullptr;

    EngineBridge *m_engine = nullptr;

    QVariantList m_presets;
    QVariantList m_canvasPresets;
    QHash<QString, QPair<int, int>> m_presetSizes;
    QString m_presetId = QStringLiteral("9x16-1080");
    int m_canvasWidth = 1080;
    int m_canvasHeight = 1920;
    int m_safeTop = 220;
    int m_safeBottom = 420;
    int m_mainWidth = 1920;
    int m_mainHeight = 1080;
    QString m_mode = QStringLiteral("fit");
    QString m_safeAreaRule;
    bool m_safeAreaVisible = true;
    bool m_canvasFromUser = false;

    int m_sceneIndex = -1;
    QString m_sceneName;
    QJsonObject m_scene;
    QJsonObject m_sizes;
    // id -> {name, kind} for the scene at plan time, and the plan's richer
    // per-item metadata (role/origin/behaviour/size).
    QHash<qulonglong, QString> m_itemNames;
    QHash<qulonglong, QString> m_itemKinds;
    QHash<qulonglong, QVariantMap> m_planItems;
    QHash<qulonglong, QString> m_hiddenReasons;
    QJsonArray m_placements;
    QJsonArray m_baseline;
    QVariantList m_rows;
    QVariantList m_planNotes;
    QVariantList m_skipped;

    QVariantList m_errors;
    QVariantList m_warnings;
    bool m_valid = false;
    bool m_dirty = false;
    bool m_reloading = false;
};
