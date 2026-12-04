#pragma once

#include <QJsonArray>
#include <QJsonObject>
#include <QLibrary>
#include <QObject>
#include <QString>
#include <QVariantList>
#include <QVariantMap>

#include <functional>

#include <ferrous_multiview.h>

// Qt binding for `ferrous_multiview_ffi.dll`: the `ferrous.multiview/1`
// configuration and the `ferrous.multiview.geometry/1` rectangles.
//
// The library is the single source of truth for the grid. This bridge never
// derives a cell, gap or tile size itself: every geometry value the panel draws
// comes from `ferrous_multiview_geometry_json(config, canvas_w, canvas_h)`. The
// P1-6 auxiliary renderer will be handed the exact same config JSON and
// geometry JSON, so the preview and the projector cannot disagree.
//
// Scope: the panel edits and previews **configuration only**. The P1-6 renderer
// (the one that draws real scene textures into these rectangles) does not exist
// yet; nothing here drives a compositor or a projector window.
//
// Every returned `char *` is released with `ferrous_multiview_string_free`;
// `ferrous_multiview_last_error()` is thread-local and never freed.
class MultiviewBridge final : public QObject
{
    Q_OBJECT

    // ---- availability -----------------------------------------------------
    Q_PROPERTY(bool available READ available NOTIFY stateChanged)
    Q_PROPERTY(QString libraryPath READ libraryPath NOTIFY stateChanged)
    Q_PROPERTY(QString abiVersion READ abiVersion NOTIFY stateChanged)
    Q_PROPERTY(QString versionString READ versionString NOTIFY stateChanged)
    Q_PROPERTY(QString detail READ detail NOTIFY stateChanged)
    Q_PROPERTY(QString lastError READ lastError NOTIFY stateChanged)
    Q_PROPERTY(QVariantList lastLoadErrors READ lastLoadErrors NOTIFY stateChanged)

    // ---- validation -------------------------------------------------------
    Q_PROPERTY(bool valid READ valid NOTIFY stateChanged)
    Q_PROPERTY(QVariantList errors READ errors NOTIFY stateChanged)
    Q_PROPERTY(QString status READ status NOTIFY stateChanged)

    // ---- configuration (ferrous.multiview/1) -------------------------------
    Q_PROPERTY(QString configJson READ configJson NOTIFY configChanged)
    Q_PROPERTY(bool autoGrid READ autoGrid NOTIFY configChanged)
    Q_PROPERTY(int columns READ columns NOTIFY configChanged)
    Q_PROPERTY(int rows READ rows NOTIFY configChanged)
    Q_PROPERTY(int gapPx READ gapPx NOTIFY configChanged)
    Q_PROPERTY(int marginPx READ marginPx NOTIFY configChanged)
    Q_PROPERTY(bool labelsEnabled READ labelsEnabled NOTIFY configChanged)
    Q_PROPERTY(QString labelPosition READ labelPosition NOTIFY configChanged)
    Q_PROPERTY(int maxChars READ maxChars NOTIFY configChanged)
    Q_PROPERTY(bool safeArea READ safeArea NOTIFY configChanged)
    Q_PROPERTY(QString background READ background NOTIFY configChanged)
    Q_PROPERTY(int tileCount READ tileCount NOTIFY configChanged)
    Q_PROPERTY(int projectorCount READ projectorCount NOTIFY configChanged)

    // ---- geometry (ferrous.multiview.geometry/1) ---------------------------
    Q_PROPERTY(int canvasWidth READ canvasWidth NOTIFY geometryChanged)
    Q_PROPERTY(int canvasHeight READ canvasHeight NOTIFY geometryChanged)
    Q_PROPERTY(QVariantMap grid READ grid NOTIFY geometryChanged)
    Q_PROPERTY(QVariantList tiles READ tiles NOTIFY geometryChanged)
    Q_PROPERTY(QVariantList emptyCells READ emptyCells NOTIFY geometryChanged)
    Q_PROPERTY(QVariantList warnings READ warnings NOTIFY geometryChanged)
    Q_PROPERTY(QVariantMap safeRect READ safeRect NOTIFY geometryChanged)

    // ---- projector rows (parsed from the config) --------------------------
    Q_PROPERTY(QVariantList projectors READ projectors NOTIFY configChanged)

public:
    explicit MultiviewBridge(QObject *parent = nullptr);
    ~MultiviewBridge() override;

    bool available() const;
    QString libraryPath() const { return m_libraryPath; }
    QString abiVersion() const { return m_abiVersionText; }
    QString versionString() const { return m_versionString; }
    QString detail() const { return m_detail; }
    QString lastError() const { return m_lastError; }
    QVariantList lastLoadErrors() const { return m_lastLoadErrors; }

    bool valid() const { return m_valid; }
    QVariantList errors() const { return m_errors; }
    QString status() const { return m_status; }

    QString configJson() const;
    bool autoGrid() const;
    int columns() const;
    int rows() const;
    int gapPx() const;
    int marginPx() const;
    bool labelsEnabled() const;
    QString labelPosition() const;
    int maxChars() const;
    bool safeArea() const;
    QString background() const;
    int tileCount() const;
    int projectorCount() const;

    int canvasWidth() const { return m_canvasWidth; }
    int canvasHeight() const { return m_canvasHeight; }
    QVariantMap grid() const { return m_grid; }
    QVariantList tiles() const { return m_tiles; }
    QVariantList emptyCells() const { return m_emptyCells; }
    QVariantList warnings() const { return m_warnings; }
    QVariantMap safeRect() const { return m_safeRect; }

    QVariantList projectors() const { return m_projectors; }

    // Preview canvas size in pixels. The panel forwards the preview item's
    // logical size; the clamped value feeds geometry_json. Values below the
    // crate's 64 x 36 minimum are ignored, so an item that has not been laid
    // out yet keeps the last canvas.
    Q_INVOKABLE void setCanvasSize(int width, int height);

    // Whole-document load (also the verify hook). A document that does not
    // parse or validate is **rejected**: the working config is kept and the
    // paths are exposed in lastLoadErrors/lastError. A valid document replaces
    // the working config.
    Q_INVOKABLE bool loadConfigJson(const QString &json);
    Q_INVOKABLE bool reloadDefaults();

    // Grid controls.
    Q_INVOKABLE void setAutoGrid(bool enabled);
    Q_INVOKABLE void setColumns(int columns);
    Q_INVOKABLE void setRows(int rows);
    Q_INVOKABLE void setGapPx(int gap);
    Q_INVOKABLE void setMarginPx(int margin);

    // Label / safe-area controls.
    Q_INVOKABLE void setLabelsEnabled(bool enabled);
    Q_INVOKABLE void setLabelPosition(const QString &position);
    Q_INVOKABLE void setMaxChars(int chars);
    Q_INVOKABLE void setSafeArea(bool enabled);

    // Tiles. `index` is the tile's index in the config array (0-based and
    // contiguous after setTileCount/addTile/removeTileAt).
    Q_INVOKABLE bool setTileCount(int count);
    Q_INVOKABLE bool addTile(const QString &scene = QString());
    Q_INVOKABLE bool removeTileAt(int index);
    Q_INVOKABLE bool setTileScene(int index, const QString &scene);
    Q_INVOKABLE bool setTileFit(int index, const QString &fit);
    Q_INVOKABLE bool setTileLabelOverride(int index, const QString &text);
    Q_INVOKABLE bool setTileMuted(int index, bool muted);

    // Projectors. addProjector() appends a `program` projector at 640 x 360.
    Q_INVOKABLE bool addProjector();
    Q_INVOKABLE bool removeProjector(int index);
    Q_INVOKABLE bool setProjectorId(int index, const QString &id);
    Q_INVOKABLE bool setProjectorTarget(int index, const QString &target);
    Q_INVOKABLE bool setProjectorScene(int index, const QString &scene);
    Q_INVOKABLE bool setProjectorDisplay(int index, const QString &display);
    Q_INVOKABLE bool setProjectorFullscreen(int index, bool fullscreen);
    Q_INVOKABLE bool setProjectorX(int index, int x);
    Q_INVOKABLE bool setProjectorY(int index, int y);
    Q_INVOKABLE bool setProjectorWidth(int index, int width);
    Q_INVOKABLE bool setProjectorHeight(int index, int height);

    // Verify/diagnostics summary (one compact JSON object).
    Q_INVOKABLE QString report() const;

signals:
    void stateChanged();
    void configChanged();
    void geometryChanged();

private:
    using AbiVersionFn = quint32 (*)();
    using VersionStringFn = const char *(*)();
    using LastErrorFn = const char *(*)();
    using StringFreeFn = void (*)(char *);
    using ConfigJsonFn = qint32 (*)(char **);
    using ValidateFn = qint32 (*)(const char *, char **);
    using GeometryFn = qint32 (*)(const char *, quint32, quint32, char **);

    void loadLibrary();
    bool adoptDefaults();
    void commit();
    void refresh();
    void recomputeGeometry();
    void rebuildProjectors();
    bool validateConfig(const QJsonObject &config, QVariantList *errors);
    bool patchTile(int index, const QString &label,
                   const std::function<void(QJsonObject &)> &patch);
    bool patchProjector(int index, const QString &label,
                        const std::function<void(QJsonObject &)> &patch);
    QJsonObject defaultTile(int index) const;
    QVariantMap rectMap(const QJsonObject &rect) const;
    QString configText(const QJsonObject &config) const;
    QString takeLastError() const;
    void setLastError(const QString &error);

    QLibrary *m_library = nullptr;
    QString m_libraryPath;
    QString m_abiVersionText;
    QString m_versionString;
    QString m_detail;
    QString m_lastError;
    QString m_status;
    bool m_abiOk = false;

    AbiVersionFn m_abiVersion = nullptr;
    VersionStringFn m_versionStringFn = nullptr;
    LastErrorFn m_lastErrorFn = nullptr;
    StringFreeFn m_stringFree = nullptr;
    ConfigJsonFn m_configFn = nullptr;
    ValidateFn m_validate = nullptr;
    GeometryFn m_geometry = nullptr;

    QJsonObject m_config;
    bool m_valid = false;
    QVariantList m_errors;
    QVariantList m_lastLoadErrors;

    int m_canvasWidth = 1280;
    int m_canvasHeight = 720;
    QVariantMap m_grid;
    QVariantList m_tiles;
    QVariantList m_emptyCells;
    QVariantList m_warnings;
    QVariantMap m_safeRect;

    QVariantList m_projectors;
};
