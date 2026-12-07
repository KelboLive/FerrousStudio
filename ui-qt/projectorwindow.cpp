#include "projectorwindow.h"

#include "enginebridge.h"

#include "ferrous.h"

#include <QDebug>
#include <QDir>
#include <QGuiApplication>
#include <QQuickWindow>
#include <QScreen>
#include <QSettings>
#include <QSGSimpleTextureNode>
#include <QSGTexture>
#include <QtQuick/qsgtexture_platform.h>
#include <rhi/qrhi.h>
#include <rhi/qrhi_platform.h>

#include <d3d11.h>
#include <d3d11_1.h>
#include <d3d11_4.h>
#include <dxgi1_2.h>
#include <wrl/client.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <cstddef>
#include <cstring>
#include <memory>
#include <utility>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

qint64 steadyNowMs()
{
    using namespace std::chrono;
    return duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count();
}

qint64 luidValue(const LUID &luid)
{
    return (qint64(luid.HighPart) << 32) | qint64(luid.LowPart);
}

QString codeText(qint32 code)
{
    switch (code) {
    case FERROUS_OK: return QStringLiteral("OK");
    case FERROUS_E_INVALID: return QStringLiteral("invalid (-1)");
    case FERROUS_E_NOT_RUNNING: return QStringLiteral("not running (-2)");
    case FERROUS_E_BUSY: return QStringLiteral("busy (-3)");
    case FERROUS_E_ENGINE: return QStringLiteral("engine (-4)");
    case FERROUS_E_PANIC: return QStringLiteral("panic (-5)");
    case FERROUS_E_UNSUPPORTED: return QStringLiteral("unsupported (-6)");
    case FERROUS_E_TIMEOUT: return QStringLiteral("timeout (-7)");
    case FERROUS_E_AGAIN: return QStringLiteral("again (-8)");
    default: return QStringLiteral("code %1").arg(code);
    }
}

QSGTexture *makeRhiTexture(QRhiTexture::Format format, ID3D11Texture2D *native,
                           const QSize &size, QQuickWindow *window, QRhi *rhi)
{
    QRhiTexture *rhiTexture = rhi->newTexture(format, size, 1, {});
    if (!rhiTexture) {
        return nullptr;
    }

    // Native ownership is not taken by QRhiTexture::createFrom(). The node keeps the opened
    // ID3D11Texture2D alive in its slot.
    if (!rhiTexture->createFrom({reinterpret_cast<quint64>(native), 0})) {
        delete rhiTexture;
        return nullptr;
    }

    QSGTexture *qsgTexture = window->createTextureFromRhiTexture(
        rhiTexture, QQuickWindow::TextureIsOpaque);
    if (!qsgTexture) {
        // createTextureFromRhiTexture did not take ownership on failure.
        delete rhiTexture;
    }
    return qsgTexture;
}

// A QML-created object cannot take a constructor argument, so the controller is created empty and
// initialised by `engineObject`. Keep the settings file beside the profile the evidence runs use,
// so a --verify pass cannot inherit (or leave) a user's projector geometry.
QString settingsFile()
{
    const QString override = qEnvironmentVariable("FERROUS_QT_PROFILE_DIR").trimmed();
    if (!override.isEmpty())
        return QDir(override).filePath(QStringLiteral("projectors.ini"));
    return QString();
}

std::unique_ptr<QSettings> makeSettings()
{
    const QString path = settingsFile();
    if (!path.isEmpty())
        return std::make_unique<QSettings>(path, QSettings::IniFormat);
    return std::make_unique<QSettings>();
}

} // namespace

// ---------------------------------------------------------------------------
// ProjectorWindowModel
// ---------------------------------------------------------------------------

ProjectorWindowModel::ProjectorWindowModel(QObject *parent)
    : QAbstractListModel(parent)
{
}

int ProjectorWindowModel::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : int(m_rows.size());
}

const ProjectorWindowModel::Row *ProjectorWindowModel::rowAt(int row) const
{
    if (row < 0 || row >= int(m_rows.size()))
        return nullptr;
    return &m_rows[row];
}

ProjectorWindowModel::Row *ProjectorWindowModel::rowAt(int row)
{
    if (row < 0 || row >= int(m_rows.size()))
        return nullptr;
    return &m_rows[row];
}

int ProjectorWindowModel::rowForSlot(int slot) const
{
    for (int i = 0; i < int(m_rows.size()); ++i) {
        if (m_rows[i].slot == slot)
            return i;
    }
    return -1;
}

int ProjectorWindowModel::rowForIndex(int index) const
{
    if (index < 0)
        return -1;
    for (int i = 0; i < int(m_rows.size()); ++i) {
        if (m_rows[i].index == index)
            return i;
    }
    return -1;
}

int ProjectorWindowModel::addRow(const Row &row)
{
    const int at = int(m_rows.size());
    beginInsertRows(QModelIndex(), at, at);
    m_rows.append(row);
    endInsertRows();
    return at;
}

void ProjectorWindowModel::removeRowAt(int row)
{
    if (row < 0 || row >= int(m_rows.size()))
        return;
    beginRemoveRows(QModelIndex(), row, row);
    m_rows.remove(row);
    endRemoveRows();
}

void ProjectorWindowModel::touchRow(int row)
{
    if (row < 0 || row >= int(m_rows.size()))
        return;
    emit dataChanged(index(row, 0), index(row, 0));
}

QVariant ProjectorWindowModel::data(const QModelIndex &index, int role) const
{
    const Row *row = rowAt(index.row());
    if (!index.isValid() || row == nullptr)
        return QVariant();

    switch (role) {
    case SlotRole: return row->slot;
    case IndexRole: return row->index;
    case IdRole: return row->id;
    case TitleRole: return row->title;
    case TargetRole: return row->target;
    case TargetLabelRole: return row->targetLabel;
    case SceneRole: return row->scene;
    case ScreenRole: return row->screen;
    case ScreenFoundRole: return row->screenFound;
    case FullscreenRole: return row->fullscreen;
    case AlwaysOnTopRole: return row->alwaysOnTop;
    case XRole: return row->x;
    case YRole: return row->y;
    case WidthRole: return row->width;
    case HeightRole: return row->height;
    case LiveRole: return row->live;
    case StateRole: return row->state;
    case ReasonRole: return row->reason;
    case FpsRole: return row->fps;
    case GenerationRole: return qulonglong(row->generation);
    case SourceSizeRole: return row->sourceSize;
    default: return QVariant();
    }
}

QHash<int, QByteArray> ProjectorWindowModel::roleNames() const
{
    return {
        {SlotRole, QByteArrayLiteral("slot")},
        {IndexRole, QByteArrayLiteral("projectorIndex")},
        {IdRole, QByteArrayLiteral("projectorId")},
        {TitleRole, QByteArrayLiteral("title")},
        {TargetRole, QByteArrayLiteral("target")},
        {TargetLabelRole, QByteArrayLiteral("targetLabel")},
        {SceneRole, QByteArrayLiteral("scene")},
        {ScreenRole, QByteArrayLiteral("screenName")},
        {ScreenFoundRole, QByteArrayLiteral("screenFound")},
        {FullscreenRole, QByteArrayLiteral("wantFullscreen")},
        {AlwaysOnTopRole, QByteArrayLiteral("alwaysOnTop")},
        {XRole, QByteArrayLiteral("windowX")},
        {YRole, QByteArrayLiteral("windowY")},
        {WidthRole, QByteArrayLiteral("windowWidth")},
        {HeightRole, QByteArrayLiteral("windowHeight")},
        {LiveRole, QByteArrayLiteral("live")},
        {StateRole, QByteArrayLiteral("stateText")},
        {ReasonRole, QByteArrayLiteral("reasonText")},
        {FpsRole, QByteArrayLiteral("fps")},
        {GenerationRole, QByteArrayLiteral("generation")},
        {SourceSizeRole, QByteArrayLiteral("sourceSize")},
    };
}

// ---------------------------------------------------------------------------
// ProjectorOutputController (GUI thread)
// ---------------------------------------------------------------------------

ProjectorOutputController::ProjectorOutputController(QObject *parent)
    : QObject(parent)
{
    m_model = new ProjectorWindowModel(this);
    m_pollTimer.setInterval(250);
    connect(&m_pollTimer, &QTimer::timeout, this, &ProjectorOutputController::poll);
    refreshScreens();
}

ProjectorOutputController::~ProjectorOutputController()
{
    // A ring this controller asked for must not outlive it: the engine would keep the program
    // canvas composing for a window nobody draws. Shutdown order makes this a no-op at exit.
    withdrawRing();
}

QObject *ProjectorOutputController::engineObject() const
{
    return m_bridge;
}

void ProjectorOutputController::setEngineObject(QObject *engine)
{
    auto *bridge = qobject_cast<EngineBridge *>(engine);
    if (m_bridge == bridge)
        return;
    m_bridge = bridge;
    emit engineChanged();
    start();
}

void ProjectorOutputController::start()
{
    if (m_started || m_bridge == nullptr)
        return;
    m_started = true;
    if (m_bridge) {
        m_engineEpoch = m_bridge->engineEpoch();
        m_gpuEpoch = m_bridge->gpuEpoch();
    }
    m_pollTimer.start();
    qInfo().noquote() << "[projector] controller ready | windows:" << openCount()
                      << "| ring owners:" << (m_bridge ? m_bridge->programRingOwnerCount() : 0);
    updateStates();
}

QAbstractItemModel *ProjectorOutputController::windows() const
{
    return m_model.data();
}

int ProjectorOutputController::freeSlot() const
{
    for (int slot = 0; slot < kMaxOpen; ++slot) {
        if (!m_slots[size_t(slot)].open.load(std::memory_order_relaxed))
            return slot;
    }
    return -1;
}

QString ProjectorOutputController::persistedKey(int index, const QString &id) const
{
    if (!id.trimmed().isEmpty())
        return id.trimmed();
    return QStringLiteral("index-%1").arg(index);
}

void ProjectorOutputController::loadPlacement(int index, const QString &id, int *x, int *y,
                                              int *width, int *height, QString *screen,
                                              bool *fullscreen, bool *onTop) const
{
    const std::unique_ptr<QSettings> settings = makeSettings();
    settings->beginGroup(QStringLiteral("projector/%1").arg(persistedKey(index, id)));
    const QVariant savedX = settings->value(QStringLiteral("x"));
    if (savedX.isValid()) {
        if (x)
            *x = savedX.toInt();
        if (y)
            *y = settings->value(QStringLiteral("y"), *y).toInt();
        if (width)
            *width = settings->value(QStringLiteral("w"), *width).toInt();
        if (height)
            *height = settings->value(QStringLiteral("h"), *height).toInt();
    }
    const QVariant savedScreen = settings->value(QStringLiteral("screen"));
    if (savedScreen.isValid() && screen)
        *screen = savedScreen.toString();
    const QVariant savedFull = settings->value(QStringLiteral("fullscreen"));
    if (savedFull.isValid() && fullscreen)
        *fullscreen = savedFull.toBool();
    const QVariant savedTop = settings->value(QStringLiteral("onTop"));
    if (savedTop.isValid() && onTop)
        *onTop = savedTop.toBool();
    settings->endGroup();
}

void ProjectorOutputController::savePlacement(int slot) const
{
    const int row = m_model ? m_model->rowForSlot(slot) : -1;
    const auto *entry = m_model ? m_model->rowAt(row) : nullptr;
    if (entry == nullptr)
        return;
    const std::unique_ptr<QSettings> settings = makeSettings();
    settings->beginGroup(QStringLiteral("projector/%1")
                             .arg(persistedKey(entry->index, entry->id)));
    settings->setValue(QStringLiteral("x"), entry->x);
    settings->setValue(QStringLiteral("y"), entry->y);
    settings->setValue(QStringLiteral("w"), entry->width);
    settings->setValue(QStringLiteral("h"), entry->height);
    settings->setValue(QStringLiteral("screen"), entry->screen);
    settings->setValue(QStringLiteral("fullscreen"), entry->fullscreen);
    settings->setValue(QStringLiteral("onTop"), entry->alwaysOnTop);
    settings->endGroup();
}

QString ProjectorOutputController::openRefusal(const QString &target) const
{
    if (target == QLatin1String("program"))
        return QString();
    if (target == QLatin1String("scene")) {
        return QStringLiteral(
            "a scene projector needs a \"scene:<name>\" engine target, which this engine does not "
            "publish; only the program can be projected");
    }
    if (target == QLatin1String("multiview")) {
        return QStringLiteral(
            "a multiview projector needs the engine's grid compose, which does not exist yet; only "
            "the program can be projected");
    }
    return QStringLiteral("unsupported projector target \"%1\"").arg(target);
}

int ProjectorOutputController::openProjector(int index, const QString &id, const QString &target,
                                             const QString &scene, const QString &display,
                                             bool fullscreen, int x, int y, int width, int height)
{
    if (m_model == nullptr)
        return -1;
    const int existing = m_model->rowForIndex(index);
    if (existing >= 0)
        return m_model->rowAt(existing)->slot;

    if (!openRefusal(target).isEmpty()) {
        qInfo().noquote() << "[projector] open refused | index" << index << "| target" << target
                          << "|" << openRefusal(target);
        return -1;
    }
    const int slot = freeSlot();
    if (slot < 0) {
        qInfo().noquote() << "[projector] open refused | index" << index << "| all"
                          << kMaxOpen << "window slots are in use";
        return -1;
    }

    ProjectorWindowModel::Row row;
    row.slot = slot;
    row.index = index;
    row.id = id;
    row.target = target;
    row.targetLabel = QStringLiteral("Program");
    row.scene = scene;
    row.title = id.trimmed().isEmpty()
                    ? QStringLiteral("Projector %1").arg(index + 1)
                    : id.trimmed();
    row.screen = display.trimmed();
    row.fullscreen = fullscreen;
    row.x = x;
    row.y = y;
    // A projector with no configured window rect ("window chosen by the shell") gets a usable
    // default instead of the 160x90 floor.
    row.width = width > 0 ? std::max(160, width) : 960;
    row.height = height > 0 ? std::max(90, height) : 540;
    row.alwaysOnTop = false;

    // The multiview config is the panel's declared placement; the last window the user actually
    // dragged wins, so a projector reopens where it was left. (MultiviewBridge keeps its config in
    // memory only, so the window's own geometry lives in QSettings.)
    loadPlacement(index, id, &row.x, &row.y, &row.width, &row.height, &row.screen,
                  &row.fullscreen, &row.alwaysOnTop);
    row.width = std::max(160, row.width);
    row.height = std::max(90, row.height);

    SlotState &state = m_slots[size_t(slot)];
    state.open.store(true, std::memory_order_relaxed);
    state.demand.store(false, std::memory_order_relaxed);
    state.exposed.store(true, std::memory_order_relaxed);
    state.showing.store(false, std::memory_order_relaxed);
    state.serial.store(0, std::memory_order_relaxed);
    state.frames.store(0, std::memory_order_relaxed);
    state.lastFrameMs.store(0, std::memory_order_relaxed);
    state.width.store(0, std::memory_order_relaxed);
    state.height.store(0, std::memory_order_relaxed);
    state.generation.store(0, std::memory_order_relaxed);
    state.lastAcquireCode.store(0, std::memory_order_relaxed);
    state.deviceError.store(0, std::memory_order_relaxed);
    state.luidMismatch.store(false, std::memory_order_relaxed);
    state.consumer.store(0, std::memory_order_relaxed);
    state.ringSlot.store(0, std::memory_order_relaxed);
    state.lastAgainMs.store(0, std::memory_order_relaxed);

    m_model->addRow(row);
    qInfo().noquote() << "[projector] opened | index" << index << "| slot" << slot << "|"
                      << row.title << "|" << row.width << "x" << row.height << "at" << row.x
                      << row.y << "| display" << (row.screen.isEmpty() ? "default" : row.screen)
                      << "|" << (row.fullscreen ? "fullscreen" : "windowed");

    requestRing();
    updateStates();
    emit stateChanged();

    if (!m_ringRequested && !m_ringFailed) {
        // The engine is starting or a command owns it: the 250 ms tick retries.
        qInfo().noquote() << "[projector] program ring request deferred (engine not ready)";
    }
    return slot;
}

void ProjectorOutputController::resetSlot(int slot)
{
    if (slot < 0 || slot >= kMaxOpen)
        return;
    SlotState &state = m_slots[size_t(slot)];
    state.demand.store(false, std::memory_order_relaxed);
    state.exposed.store(true, std::memory_order_relaxed);
    state.showing.store(false, std::memory_order_relaxed);
    state.open.store(false, std::memory_order_relaxed);
    state.frames.store(0, std::memory_order_relaxed);
    state.serial.store(0, std::memory_order_relaxed);
    state.lastFrameMs.store(0, std::memory_order_relaxed);
    state.generation.store(0, std::memory_order_relaxed);
    state.lastAcquireCode.store(0, std::memory_order_relaxed);
    state.deviceError.store(0, std::memory_order_relaxed);
    state.luidMismatch.store(false, std::memory_order_relaxed);
    // The window's consumer lease is gone with it (the per-frame lease was already released);
    // forgetting the index here is what keeps a reopened window from reusing a stale wait value.
    state.consumer.store(0, std::memory_order_relaxed);
    state.ringSlot.store(0, std::memory_order_relaxed);
    state.lastAgainMs.store(0, std::memory_order_relaxed);
}

void ProjectorOutputController::closeSlot(int slot)
{
    if (m_model == nullptr)
        return;
    const int row = m_model->rowForSlot(slot);
    if (row < 0)
        return;
    const auto *entry = m_model->rowAt(row);
    qInfo().noquote() << "[projector] closing | slot" << slot << "|"
                      << (entry ? entry->title : QString()) << "| index"
                      << (entry ? entry->index : -1) << "| consumer"
                      << m_slots[size_t(slot)].consumer.load(std::memory_order_relaxed);
    savePlacement(slot);
    m_model->removeRowAt(row);
    resetSlot(slot);

    // The lease is per painted frame and per consumer, so this window's lease is already gone and
    // the engine only drops the lease count it holds; a generated ring another window still
    // samples stays alive until that window releases too. Withdrawing the ring is only about the
    // request: the last projector out turns the program ring off, unless the Preview dock still
    // draws it (EngineBridge counts owners).
    if (openCount() == 0)
        withdrawRing();

    updateStates();
    emit stateChanged();
}

void ProjectorOutputController::closeProjectorIndex(int index)
{
    if (m_model == nullptr)
        return;
    const int row = m_model->rowForIndex(index);
    if (row < 0)
        return;
    closeSlot(m_model->rowAt(row)->slot);
}

void ProjectorOutputController::closeAll()
{
    if (m_model == nullptr)
        return;
    while (m_model->rowCount() > 0)
        closeSlot(m_model->rowAt(0)->slot);
}

void ProjectorOutputController::noteProjectorRemoved(int index)
{
    closeProjectorIndex(index);
    if (m_model == nullptr)
        return;
    // The multiview config addresses its projectors by position, so removing one shifts every row
    // after it. Without this, a still-open window would be shown on the wrong card.
    bool moved = false;
    for (int row = 0; row < m_model->rowCount(); ++row) {
        auto *entry = m_model->rowAt(row);
        if (entry->index > index) {
            entry->index -= 1;
            m_model->touchRow(row);
            moved = true;
        }
    }
    if (moved) {
        updateStates();
        emit stateChanged();
    }
}

bool ProjectorOutputController::isIndexOpen(int index) const
{
    return m_model != nullptr && m_model->rowForIndex(index) >= 0;
}

int ProjectorOutputController::slotForIndex(int index) const
{
    if (m_model == nullptr)
        return -1;
    const int row = m_model->rowForIndex(index);
    return row >= 0 ? m_model->rowAt(row)->slot : -1;
}

int ProjectorOutputController::desiredConsumers() const
{
    // Every window that may hold a lease at the same time needs its own fence: one per open
    // projector window, plus what the Preview dock needs for the same ring - two, because its lease
    // now spans a frame boundary and a second acquire can land while it is open (see
    // EngineBridge::kPreviewPaneConsumers and docs/wip/perf/AUDIT-PREVIEW.md C1). The count is a
    // property of the ring, not of this controller, so sizing it for the projectors alone would
    // leave the dock sharing a fence with a projector, and at one consumer the dock's own next
    // acquire answers FERROUS_E_AGAIN and its picture stops advancing.
    //
    // Clamped to the engine's MAX_CONSUMERS (EngineBridge::kMaxConsumers). Four projectors plus the
    // dock's two leases are six consumers' worth of leases for four fences: the acquires past the
    // fourth answer FERROUS_E_AGAIN, which is safe - that window keeps its last picture and asks
    // again on its next tick - and the ring never serves fewer than it should.
    int consumers = openCount();
    if (m_bridge != nullptr) {
        const int owners = m_bridge->programRingOwnerCount();
        // `owners` counts the ring's owner bits (PreviewPaneRing, ProjectorRing). Before this
        // controller joins, any owner is the dock; afterwards, more than one owner means the dock
        // is drawing the same ring.
        const bool dockOwnsRing = m_ringRequested ? owners > 1 : owners > 0;
        if (dockOwnsRing)
            consumers += int(EngineBridge::kPreviewPaneConsumers);
    }
    return std::clamp(consumers, 1, int(EngineBridge::kMaxConsumers));
}

int ProjectorOutputController::ringConsumers() const
{
    return m_ringConsumers.load(std::memory_order_relaxed);
}

QVariantMap ProjectorOutputController::stateForIndex(int index) const
{
    return m_states.value(QString::number(index)).toMap();
}

bool ProjectorOutputController::alwaysOnTop(int slot) const
{
    const int row = m_model ? m_model->rowForSlot(slot) : -1;
    const auto *entry = m_model ? m_model->rowAt(row) : nullptr;
    return entry != nullptr && entry->alwaysOnTop;
}

void ProjectorOutputController::setAlwaysOnTop(int slot, bool on)
{
    const int row = m_model ? m_model->rowForSlot(slot) : -1;
    auto *entry = m_model ? m_model->rowAt(row) : nullptr;
    if (entry == nullptr || entry->alwaysOnTop == on)
        return;
    entry->alwaysOnTop = on;
    m_model->touchRow(row);
    savePlacement(slot);
    updateStates();
    emit stateChanged();
}

void ProjectorOutputController::setWindowVisible(int slot, bool visible)
{
    if (slot < 0 || slot >= kMaxOpen)
        return;
    m_slots[size_t(slot)].demand.store(visible, std::memory_order_relaxed);
    if (visible && m_slots[size_t(slot)].frames.load(std::memory_order_relaxed) == 0
        && m_ringRequested) {
        // A window shown long after its ring was requested must not look stalled on its first
        // poll: the 4 s stall clock starts now, not when the ring was enabled.
        m_requestedAtMs = steadyNowMs();
    }
    if (!visible && m_ringRequested && !anyWindowDemand())
        withdrawRing();
    else if (visible && !m_ringRequested && !m_ringFailed && openCount() > 0
             && anyWindowDemand())
        requestRing();
    updateStates();
    emit stateChanged();
}

void ProjectorOutputController::noteWindowExposed(int slot, bool exposed)
{
    if (slot < 0 || slot >= kMaxOpen)
        return;
    SlotState &state = m_slots[size_t(slot)];
    if (!state.open.load(std::memory_order_relaxed))
        return;
    if (state.exposed.exchange(exposed, std::memory_order_relaxed) == exposed)
        return;
    // Each projector window is independent of the main window's exposure (AUDIT-PREVIEW C5). A loss
    // stops the window's acquires immediately (`demandSignal` is demand && exposed); the ring itself
    // is withdrawn by the 250 ms poll once no open window still demands it - that backstop also
    // absorbs the first tick of a window that is visible but not exposed yet. A re-expose re-joins
    // at once, exactly as the first open does.
    if (exposed && !m_ringRequested && !m_ringFailed && openCount() > 0 && anyWindowDemand())
        requestRing();
    updateStates();
    emit stateChanged();
}

bool ProjectorOutputController::anyWindowDemand() const
{
    for (int slot = 0; slot < kMaxOpen; ++slot) {
        const SlotState &state = m_slots[size_t(slot)];
        if (state.open.load(std::memory_order_relaxed)
            && state.demand.load(std::memory_order_relaxed)
            && state.exposed.load(std::memory_order_relaxed))
            return true;
    }
    return false;
}

void ProjectorOutputController::noteWindowGeometry(int slot, int x, int y, int width, int height)
{
    const int row = m_model ? m_model->rowForSlot(slot) : -1;
    auto *entry = m_model ? m_model->rowAt(row) : nullptr;
    if (entry == nullptr)
        return;
    if (entry->x == x && entry->y == y && entry->width == width && entry->height == height)
        return;
    entry->x = x;
    entry->y = y;
    entry->width = width;
    entry->height = height;
    m_model->touchRow(row);
    savePlacement(slot);
    updateStates();
    emit stateChanged();
}

void ProjectorOutputController::noteWindowScreen(int slot, const QString &screenName)
{
    const int row = m_model ? m_model->rowForSlot(slot) : -1;
    auto *entry = m_model ? m_model->rowAt(row) : nullptr;
    if (entry == nullptr || entry->screen == screenName)
        return;
    entry->screen = screenName;
    refreshScreens();
    m_model->touchRow(row);
    savePlacement(slot);
    updateStates();
    emit stateChanged();
}

void ProjectorOutputController::noteWindowFullscreen(int slot, bool fullscreen)
{
    const int row = m_model ? m_model->rowForSlot(slot) : -1;
    auto *entry = m_model ? m_model->rowAt(row) : nullptr;
    if (entry == nullptr || entry->fullscreen == fullscreen)
        return;
    entry->fullscreen = fullscreen;
    m_model->touchRow(row);
    savePlacement(slot);
    updateStates();
    emit stateChanged();
}

void ProjectorOutputController::refreshScreens()
{
    QStringList names;
    const QList<QScreen *> screens = QGuiApplication::screens();
    names.reserve(screens.size());
    for (const QScreen *screen : screens) {
        if (screen != nullptr)
            names.append(screen->name());
    }
    bool changed = names != m_screens;
    if (changed)
        m_screens = names;

    if (m_model != nullptr) {
        for (int row = 0; row < m_model->rowCount(); ++row) {
            auto *entry = m_model->rowAt(row);
            const bool found = entry->screen.isEmpty() || names.contains(entry->screen);
            if (entry->screenFound != found) {
                entry->screenFound = found;
                m_model->touchRow(row);
                changed = true;
            }
        }
    }
    if (changed)
        emit screensChanged();
}

void ProjectorOutputController::requestRing()
{
    if (m_bridge == nullptr || openCount() == 0)
        return;
    // One consumer lease per open window. The count only grows within an epoch: shrinking it would
    // rebuild the generation for the windows that stay, and a configured consumer that never
    // acquires costs the producer nothing (`SharedSlot::holds` is false until that consumer takes
    // a slot). The last window out withdraws the ring, which resets it.
    const int wanted = desiredConsumers();
    if (m_ringRequested && m_consumersRequested >= wanted)
        return;
    if (!m_bridge->loaded() || !m_bridge->ready()) {
        m_ringFailed = false;
        return; // the 250 ms tick retries once the engine is up
    }
    if (!m_ringRequested) {
        const qint32 supported = m_bridge->previewSharedSupported();
        if (supported == FERROUS_E_AGAIN || supported == FERROUS_E_BUSY)
            return;
        if (supported < 0) {
            m_ringFailed = true;
            m_ringReason = QStringLiteral("ferrous_preview_shared_supported -> %1")
                               .arg(codeText(supported));
            qWarning().noquote() << "[projector]" << m_ringReason;
            return;
        }
    }

    // BGRA8 only (RGBA16F is reserved for the HDR canvas). 0x0 are hints: the ring is allocated at
    // the program canvas size and acquire reports the real size.
    //
    // The consumer count belongs here: `wanted` is what the windows need (plus the Preview dock
    // when it holds the same ring). The engine shapes the generation's fences from it, and every
    // consumer side (this controller and the Preview dock) is keyed by
    // (generation, ring slot, consumer_index).
    const qint32 code = m_bridge->previewSharedEnableFor(
        EngineBridge::ProjectorRing, 0, 0, FERROUS_PREVIEW_FORMAT_BGRA8, wanted);
    if (code == FERROUS_OK) {
        m_ringRequested = true;
        m_ringFailed = false;
        m_ringReason.clear();
        m_consumersRequested = std::max(m_consumersRequested, wanted);
        // Whatever the previous generation served says nothing about this request (the engine may
        // rebuild the ring for a new consumer count), so the served count is re-read from the next
        // acquire instead of being carried over.
        m_ringConsumers.store(0, std::memory_order_relaxed);
        m_requestedAtMs = steadyNowMs();
        m_reenableAttempts = 0;
        qInfo().noquote() << "[projector] program ring requested | owners:"
                          << m_bridge->programRingOwnerCount() << "| windows:" << openCount()
                          << "| consumers wanted:" << wanted;
        return;
    }
    if (code == FERROUS_E_AGAIN || code == FERROUS_E_BUSY)
        return;
    m_ringFailed = true;
    m_ringRequested = false;
    m_ringReason = QStringLiteral("ferrous_preview_shared_enable(program) -> %1")
                       .arg(codeText(code));
    qWarning().noquote() << "[projector]" << m_ringReason;
}

void ProjectorOutputController::withdrawRing()
{
    if (!m_ringRequested)
        return;
    m_ringRequested = false;
    m_consumersRequested = 0;
    m_ringConsumers.store(0, std::memory_order_relaxed);
    m_reenableAttempts = 0;
    m_requestedAtMs = 0;
    if (m_bridge == nullptr)
        return;
    // A ring a consumer still holds lives until it releases; the per-frame lease is already gone.
    const qint32 code = m_bridge->previewSharedDisableFor(EngineBridge::ProjectorRing);
    if (code != FERROUS_OK && code != FERROUS_E_NOT_RUNNING)
        qInfo().noquote() << "[projector] disable(program) ->" << codeText(code);
    qInfo().noquote() << "[projector] program ring withdrawn | owners:"
                      << m_bridge->programRingOwnerCount();
}

void ProjectorOutputController::poll()
{
    if (!m_started)
        return;
    if (m_bridge == nullptr) {
        m_statusText = QStringLiteral("projector: no engine bridge");
        return;
    }

    const quint64 engineEpoch = m_bridge->engineEpoch();
    const quint64 gpuEpoch = m_bridge->gpuEpoch();
    // A gpu epoch change is a compositor rebuild (video resize, settings apply, device loss). The
    // generation the windows drew is dead; the ring request is withdrawn and re-issued so the
    // render thread publishes a new one, which every window re-opens by itself.
    const bool gpuRebuild = gpuEpoch != 0 && m_gpuEpoch != 0 && gpuEpoch != m_gpuEpoch;
    m_gpuEpoch = gpuEpoch;
    if (engineEpoch != m_engineEpoch || gpuRebuild) {
        const bool first = m_engineEpoch == 0;
        m_engineEpoch = engineEpoch;
        if (!first) {
            if (m_ringRequested)
                withdrawRing();
            m_ringFailed = false;
            m_ringReason.clear();
            m_consumersRequested = 0;
            m_ringConsumers.store(0, std::memory_order_relaxed);
            for (int slot = 0; slot < kMaxOpen; ++slot) {
                SlotState &state = m_slots[size_t(slot)];
                state.serial.store(0, std::memory_order_relaxed);
                state.frames.store(0, std::memory_order_relaxed);
                state.lastFrameMs.store(0, std::memory_order_relaxed);
                state.width.store(0, std::memory_order_relaxed);
                state.height.store(0, std::memory_order_relaxed);
                state.generation.store(0, std::memory_order_relaxed);
                state.lastAcquireCode.store(0, std::memory_order_relaxed);
                state.deviceError.store(0, std::memory_order_relaxed);
                state.luidMismatch.store(false, std::memory_order_relaxed);
                state.consumer.store(0, std::memory_order_relaxed);
                state.ringSlot.store(0, std::memory_order_relaxed);
                state.lastAgainMs.store(0, std::memory_order_relaxed);
            }
            qInfo().noquote() << "[projector] engine/gpu epoch ->" << engineEpoch << "/"
                              << gpuEpoch << "(re-requesting the program ring)";
        }
    }

    refreshScreens();

    if (openCount() > 0 && !m_ringRequested && !m_ringFailed && anyWindowDemand())
        requestRing();
    else if (m_ringRequested && !anyWindowDemand()
             && (m_requestedAtMs == 0 || steadyNowMs() - m_requestedAtMs > 1000))
        withdrawRing(); // backstop; the window/item transitions withdraw immediately

    // A join by the Preview dock raises the count this ring has to serve (see desiredConsumers):
    // the dock's own enable only reshapes the generation to *its* requirement, so the window set
    // asks for the raised count here, once. Without this the dock's painting + prefetched lease
    // would take both fences of a two-consumer ring and every window's acquire would answer
    // FERROUS_E_AGAIN until the dock stopped drawing.
    if (m_ringRequested && !m_ringFailed && openCount() > 0
        && desiredConsumers() > m_consumersRequested)
        requestRing();

    // Stall recovery, the same rule as the Preview dock: a requested ring that never delivers (or
    // stopped after a compositor restart) gets disable+enable, which makes the render thread build
    // a fresh generation. Bounded, and only while a window is actually asking for frames.
    if (m_ringRequested && openCount() > 0) {
        const qint64 now = steadyNowMs();
        qint64 newest = 0;
        bool anyDemand = false;
        for (int slot = 0; slot < kMaxOpen; ++slot) {
            const SlotState &state = m_slots[size_t(slot)];
            if (!state.open.load(std::memory_order_relaxed))
                continue;
            if (state.demand.load(std::memory_order_relaxed))
                anyDemand = true;
            newest = std::max(newest, state.lastFrameMs.load(std::memory_order_relaxed));
        }
        const qint64 reference = std::max(m_requestedAtMs, newest);
        const bool stalled = anyDemand && reference > 0 && (now - reference) > 4000;
        if (stalled && m_reenableAttempts < 2
            && (m_lastReenableMs == 0 || (now - m_lastReenableMs) > 5000)) {
            ++m_reenableAttempts;
            m_lastReenableMs = now;
            const qint32 code = m_bridge->previewSharedReRequestFor(
                EngineBridge::ProjectorRing, 0, 0, FERROUS_PREVIEW_FORMAT_BGRA8,
                desiredConsumers());
            qInfo().noquote() << "[projector] program ring stalled; re-requested (attempt"
                              << m_reenableAttempts << "| consumers wanted:"
                              << desiredConsumers() << ") ->" << codeText(code);
            if (code != FERROUS_OK && code != FERROUS_E_AGAIN && code != FERROUS_E_BUSY) {
                m_ringRequested = false;
                m_ringFailed = true;
                m_ringReason = QStringLiteral("program ring re-request -> %1").arg(codeText(code));
            } else {
                m_ringConsumers.store(0, std::memory_order_relaxed);
                m_requestedAtMs = now;
            }
        }
    }

    updateStates();
}

QString ProjectorOutputController::screenStateText(const ProjectorWindowModel::Row &row)
{
    if (row.screenFound)
        return row.screen;
    if (row.screen.isEmpty())
        return QStringLiteral("default display");
    return QStringLiteral("%1 (missing)").arg(row.screen);
}

void ProjectorOutputController::updateStates()
{
    if (m_model == nullptr)
        return;

    const qint64 now = steadyNowMs();

    // 1 Hz publication rate per window, from the counters the render thread reports. A projector
    // that misses its ring lease for a frame simply counts fewer frames, which is the honest
    // number a card should show.
    if (m_fpsMs == 0 || (now - m_fpsMs) >= 1000) {
        const double seconds = m_fpsMs == 0 ? 0.0 : double(now - m_fpsMs) / 1000.0;
        for (int slot = 0; slot < kMaxOpen; ++slot) {
            const quint64 frames = m_slots[size_t(slot)].frames.load(std::memory_order_relaxed);
            if (seconds > 0.0 && frames >= m_fpsFrames[size_t(slot)])
                m_slotFps[size_t(slot)] = double(frames - m_fpsFrames[size_t(slot)]) / seconds;
            else if (seconds > 0.0)
                m_slotFps[size_t(slot)] = 0.0;
            m_fpsFrames[size_t(slot)] = frames;
        }
        m_fpsMs = now;
    }

    QVariantMap states;
    QStringList openText;
    QString status = QStringLiteral("projector output idle");
    QString detail;

    for (int row = 0; row < m_model->rowCount(); ++row) {
        auto *entry = m_model->rowAt(row);
        const SlotState &state = m_slots[size_t(entry->slot)];
        const bool open = state.open.load(std::memory_order_relaxed);
        const bool demand = state.demand.load(std::memory_order_relaxed);
        const qint64 lastFrame = state.lastFrameMs.load(std::memory_order_relaxed);
        const bool luidMismatch = state.luidMismatch.load(std::memory_order_relaxed);
        const int deviceError = state.deviceError.load(std::memory_order_relaxed);
        const quint64 frames = state.frames.load(std::memory_order_relaxed);
        const bool fresh = lastFrame > 0 && (now - lastFrame) < 3000;
        const bool live = open && demand && fresh && !luidMismatch && deviceError == 0;
        // The ring served another window at that instant (it serves one lease per consumer, and
        // fewer while the request is still at one). Not an error: the window asks again on its
        // next tick. This is what one consumer per window removes.
        const qint64 lastAgain = state.lastAgainMs.load(std::memory_order_relaxed);
        const bool contended = lastAgain > 0 && (now - lastAgain) < 1500;
        // The render thread draws only while a frame is live; an empty rect (rather than a hidden
        // item) reveals the notice without stopping the acquire loop that has to recover a stall.
        m_slots[size_t(entry->slot)].showing.store(live, std::memory_order_relaxed);

        const int width = state.width.load(std::memory_order_relaxed);
        const int height = state.height.load(std::memory_order_relaxed);
        const double fps = live ? m_slotFps[size_t(entry->slot)] : 0.0;
        const quint64 generation = state.generation.load(std::memory_order_relaxed);
        const QString sourceSize = (width > 0 && height > 0)
                                       ? QStringLiteral("%1\u00d7%2").arg(width).arg(height)
                                       : QString();

        QString reason;
        QString text;
        if (!m_bridge || !m_bridge->loaded()) {
            text = QStringLiteral("no engine");
            reason = QStringLiteral("the engine library is not loaded");
        } else if (!m_bridge->ready()) {
            text = QStringLiteral("engine starting");
            reason = QStringLiteral("waiting for the engine to finish starting");
        } else if (m_ringFailed) {
            text = QStringLiteral("no shared program ring");
            reason = m_ringReason.isEmpty()
                         ? QStringLiteral("the renderer cannot publish a shared program canvas")
                         : m_ringReason;
        } else if (luidMismatch) {
            text = QStringLiteral("adapter mismatch");
            reason = QStringLiteral("the engine and Qt are on different adapters (engine %1, Qt %2)")
                         .arg(state.engineLuid.load(std::memory_order_relaxed), 0, 16)
                         .arg(state.qtLuid.load(std::memory_order_relaxed), 0, 16);
        } else if (deviceError != 0) {
            text = QStringLiteral("device error");
            reason = QStringLiteral("a shared-texture device call failed (0x%1)")
                         .arg(quint32(deviceError), 8, 16, QLatin1Char('0'));
        } else if (!demand) {
            text = QStringLiteral("paused (window hidden)");
            reason = QStringLiteral("the window is not on screen, so its ring lease is idle");
        } else if (!fresh) {
            if (!m_ringRequested) {
                text = QStringLiteral("waiting for the ring");
                reason = QStringLiteral("the program ring is not published yet");
            } else if (contended && openCount() > 1) {
                const int serving = std::max(1, ringConsumers());
                text = QStringLiteral("waiting for the program ring");
                reason = QStringLiteral("%1 windows share %2 program lease%3; this window keeps "
                                        "its last picture and asks again on its next tick")
                             .arg(openCount())
                             .arg(serving)
                             .arg(serving == 1 ? QString() : QStringLiteral("s"));
            } else if (frames == 0) {
                text = QStringLiteral("waiting for the first program frame");
                reason = QStringLiteral("the program ring is requested and has not delivered yet");
            } else {
                text = QStringLiteral("program ring stopped");
                reason = QStringLiteral("the program ring stopped delivering frames");
            }
        } else {
            text = QStringLiteral("live \u00b7 %1 \u00b7 %2 fps")
                       .arg(sourceSize.isEmpty() ? QStringLiteral("BGRA8") : sourceSize)
                       .arg(fps, 0, 'f', 0);
        }
        if (!entry->screenFound && reason.isEmpty()) {
            reason = QStringLiteral("the configured display is gone; this projector is on the "
                                    "primary screen");
        }

        // The projector window reads live/state/reason/size from this row, so a change has to be
        // announced through the model: assigning the fields silently would leave the window's
        // no-signal notice up forever.
        if (entry->live != live || entry->state != text || entry->reason != reason
            || entry->fps != fps || entry->generation != generation
            || entry->sourceSize != sourceSize) {
            entry->live = live;
            entry->state = text;
            entry->reason = reason;
            entry->fps = fps;
            entry->generation = generation;
            entry->sourceSize = sourceSize;
            m_model->touchRow(row);
        }

        QVariantMap map;
        map.insert(QStringLiteral("open"), open);
        map.insert(QStringLiteral("slot"), entry->slot);
        map.insert(QStringLiteral("consumer"),
                   state.consumer.load(std::memory_order_relaxed));
        map.insert(QStringLiteral("index"), entry->index);
        map.insert(QStringLiteral("id"), entry->id);
        map.insert(QStringLiteral("live"), live);
        map.insert(QStringLiteral("state"), text);
        map.insert(QStringLiteral("reason"), reason);
        map.insert(QStringLiteral("screen"), screenStateText(*entry));
        map.insert(QStringLiteral("screenFound"), entry->screenFound);
        map.insert(QStringLiteral("fullscreen"), entry->fullscreen);
        map.insert(QStringLiteral("alwaysOnTop"), entry->alwaysOnTop);
        map.insert(QStringLiteral("windowText"),
                   QStringLiteral("%1\u00d7%2 at %3,%4")
                       .arg(entry->width)
                       .arg(entry->height)
                       .arg(entry->x)
                       .arg(entry->y));
        map.insert(QStringLiteral("fps"), fps);
        map.insert(QStringLiteral("sourceSize"), sourceSize);
        states.insert(QString::number(entry->index), map);

        openText.append(QStringLiteral("#%1 slot %2 consumer %3 %4")
                            .arg(entry->index)
                            .arg(entry->slot)
                            .arg(state.consumer.load(std::memory_order_relaxed))
                            .arg(text));
    }

    if (openCount() > 0) {
        status = QStringLiteral("projector output \u00b7 %1 open \u00b7 program ring %2")
                     .arg(openCount())
                     .arg(m_ringRequested ? QStringLiteral("requested")
                                          : (m_ringFailed ? QStringLiteral("unavailable")
                                                          : QStringLiteral("not yet requested")));
    }
    detail = QStringLiteral("open=%1 requested=%2 failed=%3 owners=%4 engine_epoch=%5 "
                            "gpu_epoch=%6 screens=%7 consumers=%8/%9 | %10")
                 .arg(openCount())
                 .arg(m_ringRequested ? 1 : 0)
                 .arg(m_ringFailed ? 1 : 0)
                 .arg(m_bridge ? m_bridge->programRingOwnerCount() : 0)
                 .arg(m_engineEpoch)
                 .arg(m_gpuEpoch)
                 .arg(m_screens.join(QLatin1Char(',')))
                 .arg(ringConsumers())
                 .arg(desiredConsumers())
                 .arg(openText.isEmpty() ? QStringLiteral("none")
                                         : openText.join(QStringLiteral("; ")));

    const bool changed = states != m_states || status != m_statusText || detail != m_detail;
    m_states = states;
    m_statusText = status;
    m_detail = detail;
    if (changed) {
        ++m_revision;
        emit stateChanged();
    }
}

QString ProjectorOutputController::report() const
{
    QString text = QStringLiteral("open=%1 max=%2 requested=%3 failed=%4 owners=%5 "
                                  "engine_epoch=%6 gpu_epoch=%7 screens=%8 consumers=%9/%10")
                       .arg(openCount())
                       .arg(kMaxOpen)
                       .arg(m_ringRequested ? 1 : 0)
                       .arg(m_ringFailed ? 1 : 0)
                       .arg(m_bridge ? m_bridge->programRingOwnerCount() : 0)
                       .arg(m_engineEpoch)
                       .arg(m_gpuEpoch)
                       .arg(m_screens.join(QLatin1Char(',')))
                       .arg(ringConsumers())
                       .arg(desiredConsumers());
    if (m_model != nullptr) {
        for (int row = 0; row < m_model->rowCount(); ++row) {
            const auto *entry = m_model->rowAt(row);
            const SlotState &state = m_slots[size_t(entry->slot)];
            text += QStringLiteral(" | index=%1 slot=%2 state=%3 live=%4 frames=%5 gen=%6 "
                                   "size=%7x%8 acquire=%9 luid=%10 consumer=%11 ring=%12")
                        .arg(entry->index)
                        .arg(entry->slot)
                        .arg(entry->state)
                        .arg(entry->live ? 1 : 0)
                        .arg(state.frames.load(std::memory_order_relaxed))
                        .arg(state.generation.load(std::memory_order_relaxed))
                        .arg(state.width.load(std::memory_order_relaxed))
                        .arg(state.height.load(std::memory_order_relaxed))
                        .arg(codeText(state.lastAcquireCode.load(std::memory_order_relaxed)))
                        .arg(state.luidMismatch.load(std::memory_order_relaxed) ? 0 : 1)
                        .arg(state.consumer.load(std::memory_order_relaxed))
                        .arg(state.ringSlot.load(std::memory_order_relaxed));
        }
    }
    return text;
}

// ---- render thread ---------------------------------------------------------

bool ProjectorOutputController::slotOpen(int slot) const
{
    if (slot < 0 || slot >= kMaxOpen)
        return false;
    return m_slots[size_t(slot)].open.load(std::memory_order_relaxed);
}

bool ProjectorOutputController::demandSignal(int slot) const
{
    if (slot < 0 || slot >= kMaxOpen)
        return false;
    // The QML-side `visible` and the window's exposure are different states: a minimised window
    // stays visible. The render thread may only acquire while both are true, so an occluded
    // projector never takes a lease nothing can show.
    const SlotState &state = m_slots[size_t(slot)];
    return state.demand.load(std::memory_order_relaxed)
           && state.exposed.load(std::memory_order_relaxed);
}

bool ProjectorOutputController::showing(int slot) const
{
    if (slot < 0 || slot >= kMaxOpen)
        return false;
    return m_slots[size_t(slot)].showing.load(std::memory_order_relaxed);
}

qint32 ProjectorOutputController::acquire(int slot, FerrousSharedPreview *out)
{
    if (out == nullptr)
        return FERROUS_E_INVALID;
    if (m_bridge == nullptr || !demandSignal(slot)) {
        std::memset(out, 0, sizeof(*out));
        return FERROUS_E_AGAIN;
    }
    const qint32 code = m_bridge->previewSharedAcquire(out);
    if (code == FERROUS_OK && out->consumers > 0) {
        // What the generation actually serves (one per requested consumer). The acquire is the only
        // place that knows it, and it runs on the render thread, so it is an atomic max: the value
        // for a generation cannot change, and a newer generation is re-learned on its first lease.
        int seen = m_ringConsumers.load(std::memory_order_relaxed);
        while (int(out->consumers) > seen
               && !m_ringConsumers.compare_exchange_weak(seen, int(out->consumers),
                                                         std::memory_order_relaxed,
                                                         std::memory_order_relaxed)) {
        }
    }
    return code;
}

void ProjectorOutputController::release(int /*slot*/, quint64 generation)
{
    if (m_bridge == nullptr || generation == 0)
        return;
    // Generation-scoped by design: the engine decrements this generation's lease count, so this
    // window lets go of its own consumer lease and no other window's.
    m_bridge->previewSharedRelease(generation);
}

void ProjectorOutputController::noteFrame(int slot, const FerrousSharedPreview &preview)
{
    if (slot < 0 || slot >= kMaxOpen)
        return;
    SlotState &state = m_slots[size_t(slot)];
    const quint64 seen = state.frames.fetch_add(1, std::memory_order_relaxed) + 1;
    state.serial.store(preview.serial, std::memory_order_relaxed);
    state.lastFrameMs.store(steadyNowMs(), std::memory_order_relaxed);
    state.width.store(int(preview.width), std::memory_order_relaxed);
    state.height.store(int(preview.height), std::memory_order_relaxed);
    state.generation.store(preview.generation, std::memory_order_relaxed);
    state.consumer.store(preview.consumer_index, std::memory_order_relaxed);
    state.ringSlot.store(preview.slot, std::memory_order_relaxed);
    state.lastAcquireCode.store(FERROUS_OK, std::memory_order_relaxed);
    state.deviceError.store(0, std::memory_order_relaxed);
    // A frame arrived: the window may draw it at once instead of waiting for the 250 ms poll that
    // normally decides whether a picture is live.
    if (state.demand.load(std::memory_order_relaxed))
        state.showing.store(true, std::memory_order_relaxed);
    if (seen == 1) {
        qInfo().noquote() << "[projector] first program frame | slot" << slot << "|"
                          << preview.width << "x" << preview.height << "| ring slot"
                          << preview.slot << "| consumer" << preview.consumer_index << "/"
                          << preview.consumers << "| generation" << preview.generation;
    }
}

void ProjectorOutputController::noteAcquireFailure(int slot, int code)
{
    if (slot < 0 || slot >= kMaxOpen)
        return;
    SlotState &state = m_slots[size_t(slot)];
    state.lastAcquireCode.store(code, std::memory_order_relaxed);
    // E_AGAIN is contention, not an error: the ring was serving another window at that instant
    // (it serves one lease per consumer, and fewer consumers than windows while the request is at
    // one). Remembering when keeps the state text honest instead of saying "ring stopped".
    if (code == FERROUS_E_AGAIN)
        state.lastAgainMs.store(steadyNowMs(), std::memory_order_relaxed);
}

void ProjectorOutputController::noteLuidMismatch(int slot, qint64 engineLuid, qint64 qtLuid)
{
    if (slot < 0 || slot >= kMaxOpen)
        return;
    SlotState &state = m_slots[size_t(slot)];
    state.engineLuid.store(engineLuid, std::memory_order_relaxed);
    state.qtLuid.store(qtLuid, std::memory_order_relaxed);
    if (!state.luidMismatch.exchange(true)) {
        qWarning().noquote() << "[projector] LUID mismatch on slot" << slot << ": engine"
                             << QString::number(engineLuid, 16) << "Qt"
                             << QString::number(qtLuid, 16) << "- the window keeps its notice";
    }
}

void ProjectorOutputController::noteDeviceError(int slot, int hresult)
{
    if (slot < 0 || slot >= kMaxOpen)
        return;
    m_slots[size_t(slot)].deviceError.store(hresult, std::memory_order_relaxed);
    qWarning().noquote() << "[projector] device error 0x"
                         << QString::number(quint32(hresult), 16) << "on slot" << slot;
}

// ---------------------------------------------------------------------------
// QSG node: one opened texture + fence + QSGTexture per lease identity, i.e. per
// (generation, ring slot, consumer_index).
//
// The protocol is TextureItem's/VerticalTextureNode's engine path verbatim: acquire a slot, wait
// for the shared fence to reach signal_value before Qt samples it, signal free_value from
// afterFrameEnd (after submission) and release the generation. The engine writes one fence per
// consumer per slot and its producer waits on the fences of the consumers that acquired the slot
// (ferrous-render `SharedSlot::holds`), so:
//
//  * the fence we wait on and signal is the one the acquire named (`consumer_index`), never one
//    cached by ring slot alone - two windows on the same ring slot keep independent values;
//  * the consumer index and the generation are part of the cache key, so a consumer index that
//    moved between frames opens a new entry instead of signalling another consumer's fence;
//  * every successful acquire is *closed out* with free_value on the acquired fence, even when the
//    picture cannot be imported (device failure, adapter mismatch). An acquire that is dropped
//    without signalling leaves the producer's staged GPU wait on that slot unsatisfied, which
//    stalls the render thread once all three slots are held.
// ---------------------------------------------------------------------------
class ProjectorTextureNode : public QSGSimpleTextureNode
{
public:
    struct Slot
    {
        quint64 generation = 0;
        quint32 index = 0;
        quint32 consumer = 0;
        QSize size;
        ComPtr<ID3D11Texture2D> texture;
        ComPtr<ID3D11Fence> fence;
        QSGTexture *qsg = nullptr;
        quint64 lastSignalled = 0;
    };

    struct RetiredGeneration
    {
        // Not `slots`: Qt's lowercase `slots` macro expands to nothing and breaks the range-for.
        std::vector<Slot> entries;
        int frames = 0;
    };

    ProjectorTextureNode(ProjectorTextureItem *owner, ProjectorOutputController *controller,
                         int windowSlot, QQuickWindow *window)
        : m_owner(owner)
        , m_controller(controller)
        , m_windowSlot(windowSlot)
        , m_window(window)
    {
    }

    QQuickWindow *window() const { return m_window; }
    bool deviceReady() const { return m_deviceReady; }
    bool fresh(qint64 windowMs = 1500) const
    {
        return m_lastSuccessMs > 0 && (steadyNowMs() - m_lastSuccessMs) < windowMs;
    }
    void noteSuccess() { m_lastSuccessMs = steadyNowMs(); }
    quint64 paintedGeneration() const { return m_generationPainted; }
    QString path() const { return m_path; }

    ~ProjectorTextureNode() override
    {
        if (m_owner)
            m_owner->onNodeDestroyed(this);
        // The RHI may already be gone (releaseResources() did not run): detach without deleting
        // the QSGTexture, but still release the CPU lease so the engine is not held up.
        releasePending();
        clear(false);
    }

    void destroyNow()
    {
        releasePending();
        clear(true);
    }

    qint64 qtLuid() const { return m_qtLuid; }
    bool luidMatches(qint64 engineLuid) const { return engineLuid == m_qtLuid; }
    // The producing adapter, remembered from the first acquire. A ring on another adapter can
    // never be sampled here, and every acquire on it would take a lease this device cannot sign
    // free (stranding the slot in the producer's wait set, see abandonLease), so the item stops
    // acquiring instead of asking again every 33 ms. Reopening the projector builds a new node and
    // checks again, which is the moment a person would try after changing GPUs.
    bool luidKnown() const { return m_luidKnown; }
    qint64 engineLuid() const { return m_engineLuid; }
    void noteEngineLuid(qint64 luid)
    {
        m_engineLuid = luid;
        m_luidKnown = true;
    }

    bool ensureDevice(QQuickWindow *window, QString *error)
    {
        if (m_deviceReady)
            return true;

        QRhi *rhi = window ? window->rhi() : nullptr;
        if (!rhi || rhi->backend() != QRhi::D3D11) {
            *error = QStringLiteral("Qt Quick is not using the D3D11 RHI");
            return false;
        }
        const auto *handles =
            static_cast<const QRhiD3D11NativeHandles *>(rhi->nativeHandles());
        auto *device = handles ? static_cast<ID3D11Device *>(handles->dev) : nullptr;
        if (!device) {
            *error = QStringLiteral("QRhi D3D11 native handles have no device");
            return false;
        }

        HRESULT hr = device->QueryInterface(IID_PPV_ARGS(m_device1.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("ID3D11Device1 unavailable (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return false;
        }
        hr = device->QueryInterface(IID_PPV_ARGS(m_device5.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("ID3D11Device5 unavailable (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return false;
        }

        ComPtr<ID3D11DeviceContext> context;
        device->GetImmediateContext(context.GetAddressOf());
        if (!context) {
            *error = QStringLiteral("no immediate D3D11 context");
            return false;
        }
        hr = context.As(&m_context4);
        if (FAILED(hr)) {
            *error = QStringLiteral("ID3D11DeviceContext4 unavailable (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return false;
        }

        ComPtr<IDXGIDevice> dxgiDevice;
        ComPtr<IDXGIAdapter> adapter;
        DXGI_ADAPTER_DESC desc{};
        if (FAILED(device->QueryInterface(IID_PPV_ARGS(dxgiDevice.GetAddressOf())))
            || FAILED(dxgiDevice->GetAdapter(adapter.GetAddressOf()))
            || FAILED(adapter->GetDesc(&desc))) {
            *error = QStringLiteral("could not read the Qt adapter LUID");
            return false;
        }
        m_qtLuid = luidValue(desc.AdapterLuid);
        m_deviceReady = true;
        qInfo().noquote() << "[projector] consumer on Qt adapter LUID"
                          << QString::number(m_qtLuid, 16) << "| window" << m_windowSlot;
        return true;
    }

    Slot *ensureSlot(const FerrousSharedPreview &preview, QQuickWindow *window, QRhi *rhi,
                     QString *error)
    {
        const QSize size(int(preview.width), int(preview.height));
        if (size.width() <= 0 || size.height() <= 0) {
            *error = QStringLiteral("program preview has an empty size");
            return nullptr;
        }

        const bool newGeneration = preview.generation != m_generation;
        if (!newGeneration) {
            // The cache key is the lease identity. Including the consumer index is what lets two
            // windows sample the same ring slot concurrently: each opens the fence the acquire
            // named and keeps its own last-signalled value. A window whose consumer index moved
            // gets a new entry (and a new QSGTexture over the same shared texture) rather than
            // waiting on, or signalling, the value of the consumer that held the index before it.
            // A ring resize/reformat publishes a new generation, so a hit is always the same size.
            for (Slot &slot : m_slots) {
                if (slot.generation == preview.generation && slot.index == preview.slot
                    && slot.consumer == preview.consumer_index) {
                    return &slot;
                }
            }
        }

        Slot created;
        created.generation = preview.generation;
        created.index = preview.slot;
        created.consumer = preview.consumer_index;
        created.size = size;

        // Borrowed NT handles: open them on the window's device and never CloseHandle.
        HRESULT hr = m_device1->OpenSharedResource1(
            static_cast<HANDLE>(preview.texture_handle),
            IID_PPV_ARGS(created.texture.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("OpenSharedResource1 failed (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return nullptr;
        }

        hr = m_device5->OpenSharedFence(static_cast<HANDLE>(preview.fence_handle),
                                        IID_PPV_ARGS(created.fence.GetAddressOf()));
        if (FAILED(hr)) {
            *error = QStringLiteral("OpenSharedFence failed (0x%1)")
                         .arg(quint32(hr), 8, 16, QLatin1Char('0'));
            return nullptr;
        }

        created.qsg = makeRhiTexture(QRhiTexture::BGRA8, created.texture.Get(), size, window, rhi);
        if (!created.qsg) {
            *error = QStringLiteral("QSGTexture creation from the program texture failed");
            return nullptr;
        }

        if (newGeneration) {
            // Retire the previous generation's resources for a few frames: the GPU may still be
            // sampling the last submitted frame.
            if (!m_slots.empty()) {
                m_retired.push_back({std::move(m_slots), 0});
                m_slots.clear();
            }
            m_generation = preview.generation;
            qInfo().noquote() << "[projector] generation ->" << preview.generation << size
                              << "BGRA8 | window" << m_windowSlot;
        }

        m_slots.push_back(std::move(created));
        return &m_slots.back();
    }

    void beginFrame(const FerrousSharedPreview &preview, Slot *slot)
    {
        // Safety net: if afterFrameEnd was skipped, finish the previous lease before taking
        // another one.
        if (m_leaseHeld)
            finishFrame();

        m_pendingFence = slot->fence;
        m_pendingFree = preview.free_value;
        m_pendingSignal = preview.signal_value;
        m_pendingGeneration = preview.generation;
        m_pendingSlotIndex = preview.slot;
        m_pendingConsumer = preview.consumer_index;
        m_leaseHeld = true;
        m_waited = false;

        QSGTexture *old = m_qsg;
        m_qsg = slot->qsg;
        setOwnsTexture(false);
        if (texture() != slot->qsg)
            setTexture(slot->qsg);
        if (old && old != slot->qsg && !qsgIsSlotOwned(old))
            retireQgs(old);
        m_generationPainted = preview.generation;
        m_path = QStringLiteral("createFrom(BGRA8)");
    }

    void waitFrame()
    {
        if (m_waited || !m_pendingFence)
            return;
        m_waited = true;
        if (!m_context4)
            return;
        const HRESULT hr = m_context4->Wait(m_pendingFence.Get(), m_pendingSignal);
        if (FAILED(hr)) {
            qWarning().noquote() << "[projector] ID3D11DeviceContext4::Wait failed (0x"
                                 << QString::number(quint32(hr), 16) << ")";
            if (m_controller)
                m_controller->noteDeviceError(m_windowSlot, int(hr));
        }
    }

    void finishFrame()
    {
        if (m_pendingFence) {
            Slot *slot = findSlot(m_pendingGeneration, m_pendingSlotIndex, m_pendingConsumer);
            // The engine publishes free_value = signal_value + 1; signalling it after submission
            // tells the producer the slot is reusable. The lastSignalled guard only suppresses a
            // duplicate afterFrameEnd for the same lease.
            if (m_context4 && (!slot || m_pendingFree > slot->lastSignalled)) {
                const HRESULT hr = m_context4->Signal(m_pendingFence.Get(), m_pendingFree);
                if (FAILED(hr) && m_controller)
                    m_controller->noteDeviceError(m_windowSlot, int(hr));
                if (slot)
                    slot->lastSignalled = m_pendingFree;
                m_context4->Flush();
            }
            m_pendingFence.Reset();
        }
        if (m_leaseHeld) {
            if (m_controller)
                m_controller->release(m_windowSlot, m_pendingGeneration);
            m_leaseHeld = false;
        }
        m_pendingGeneration = 0;
        m_waited = false;

        for (RetiredGeneration &retired : m_retired)
            ++retired.frames;
        while (!m_retired.empty() && m_retired.front().frames > 8) {
            for (Slot &slot : m_retired.front().entries) {
                if (slot.qsg && m_window && m_window->rhi())
                    delete slot.qsg;
            }
            m_retired.erase(m_retired.begin());
        }
        ageOrphans();
    }

    void releasePending()
    {
        if (m_pendingFence) {
            if (m_context4 && m_pendingFence->GetCompletedValue() < m_pendingFree) {
                m_context4->Signal(m_pendingFence.Get(), m_pendingFree);
                m_context4->Flush();
            }
            m_pendingFence.Reset();
        }
        if (m_leaseHeld) {
            if (m_controller)
                m_controller->release(m_windowSlot, m_pendingGeneration);
            m_leaseHeld = false;
        }
        m_pendingGeneration = 0;
        m_waited = false;
    }

    // Closes out an acquire that is not going to be painted: open the fence the lease named and
    // signal free_value on it, then release the lease. The producer only stops waiting on a slot
    // when every consumer that acquired it has signalled free_value (ferrous-render
    // `SharedSlot::holds`), so dropping a lease without this is a permanent GPU wait on that slot.
    // Only the failure paths take this route (device/adapter/import errors), so the extra
    // OpenSharedFence is not on the frame path.
    void abandonLease(const FerrousSharedPreview &preview)
    {
        if (m_context4 && m_device5 && preview.fence_handle && preview.free_value > 0) {
            ComPtr<ID3D11Fence> fence;
            const HRESULT hr = m_device5->OpenSharedFence(
                static_cast<HANDLE>(preview.fence_handle), IID_PPV_ARGS(fence.GetAddressOf()));
            if (SUCCEEDED(hr) && fence) {
                if (fence->GetCompletedValue() < preview.free_value) {
                    const HRESULT signalled = m_context4->Signal(fence.Get(), preview.free_value);
                    if (FAILED(signalled) && m_controller)
                        m_controller->noteDeviceError(m_windowSlot, int(signalled));
                }
                m_context4->Flush();
            } else if (!m_abandonWarned) {
                // The adapter cannot open the producing fence at all: the slot stays held in the
                // engine (nothing on this device can sign it). Said once, not per frame.
                m_abandonWarned = true;
                qWarning().noquote() << "[projector] could not open the acquired fence to sign it "
                                        "free (0x"
                                     << QString::number(quint32(hr), 16) << ") | window"
                                     << m_windowSlot;
            }
        }
        if (m_controller)
            m_controller->release(m_windowSlot, preview.generation);
    }

private:
    struct RetiredQgs
    {
        QSGTexture *texture = nullptr;
        int frames = 0;
    };

    Slot *findSlot(quint64 generation, quint32 index, quint32 consumer)
    {
        for (Slot &slot : m_slots) {
            if (slot.generation == generation && slot.index == index
                && slot.consumer == consumer) {
                return &slot;
            }
        }
        for (RetiredGeneration &retired : m_retired) {
            for (Slot &slot : retired.entries) {
                if (slot.generation == generation && slot.index == index
                    && slot.consumer == consumer) {
                    return &slot;
                }
            }
        }
        return nullptr;
    }

    bool qsgIsSlotOwned(QSGTexture *texture) const
    {
        if (!texture)
            return false;
        for (const Slot &slot : m_slots) {
            if (slot.qsg == texture)
                return true;
        }
        for (const RetiredGeneration &retired : m_retired) {
            for (const Slot &slot : retired.entries) {
                if (slot.qsg == texture)
                    return true;
            }
        }
        return false;
    }

    void retireQgs(QSGTexture *texture)
    {
        if (texture)
            m_orphaned.push_back({texture, 0});
    }

    void ageOrphans()
    {
        for (RetiredQgs &orphan : m_orphaned)
            ++orphan.frames;
        while (!m_orphaned.empty() && m_orphaned.front().frames > 8) {
            if (m_orphaned.front().texture && m_window && m_window->rhi())
                delete m_orphaned.front().texture;
            m_orphaned.erase(m_orphaned.begin());
        }
    }

    void clear(bool deleteTextures)
    {
        releasePending();
        if (m_qsg) {
            // Do NOT call setTexture(nullptr): QSGSimpleTextureNode::setTexture asserts a
            // non-null texture.
            if (deleteTextures && !qsgIsSlotOwned(m_qsg))
                delete m_qsg;
            m_qsg = nullptr;
        }
        for (Slot &slot : m_slots) {
            if (slot.qsg && deleteTextures)
                delete slot.qsg;
            slot.qsg = nullptr;
        }
        for (RetiredGeneration &retired : m_retired) {
            for (Slot &slot : retired.entries) {
                if (slot.qsg && deleteTextures)
                    delete slot.qsg;
                slot.qsg = nullptr;
            }
        }
        m_slots.clear();
        m_retired.clear();
        if (deleteTextures) {
            for (RetiredQgs &orphan : m_orphaned) {
                if (orphan.texture)
                    delete orphan.texture;
            }
        }
        m_orphaned.clear();
        m_generation = 0;
        m_generationPainted = 0;
    }

    QPointer<ProjectorTextureItem> m_owner;
    ProjectorOutputController *m_controller = nullptr;
    int m_windowSlot = -1;
    QQuickWindow *m_window = nullptr;
    QSGTexture *m_qsg = nullptr;
    QString m_path;
    quint64 m_generation = 0;
    quint64 m_generationPainted = 0;

    ComPtr<ID3D11Device1> m_device1;
    ComPtr<ID3D11Device5> m_device5;
    ComPtr<ID3D11DeviceContext4> m_context4;
    qint64 m_qtLuid = 0;
    qint64 m_engineLuid = 0;
    bool m_luidKnown = false;
    bool m_abandonWarned = false;
    bool m_deviceReady = false;
    qint64 m_lastSuccessMs = 0;

    std::vector<Slot> m_slots;
    std::vector<RetiredGeneration> m_retired;
    std::vector<RetiredQgs> m_orphaned;

    quint64 m_pendingSignal = 0;
    quint64 m_pendingFree = 0;
    quint64 m_pendingGeneration = 0;
    quint32 m_pendingSlotIndex = 0;
    quint32 m_pendingConsumer = 0;
    ComPtr<ID3D11Fence> m_pendingFence;
    bool m_leaseHeld = false;
    bool m_waited = false;
    qint64 m_lastAcquireMs = 0;
};

// ---------------------------------------------------------------------------
// ProjectorTextureItem
// ---------------------------------------------------------------------------

ProjectorTextureItem::ProjectorTextureItem(QQuickItem *parent)
    : QQuickItem(parent)
{
    setFlag(ItemHasContents, true);

    m_tick.setInterval(16);
    m_tick.setTimerType(Qt::PreciseTimer);
    connect(&m_tick, &QTimer::timeout, this, &ProjectorTextureItem::onTick);

    connect(this, &QQuickItem::windowChanged, this, [this](QQuickWindow *window) {
        qInfo().noquote() << "[projector] item windowChanged to"
                          << (window ? window->title() : QStringLiteral("<null>")) << "| slot"
                          << m_slot;
        m_connectedRenderSignals.store(false);
        update();
    });
}

ProjectorTextureItem::~ProjectorTextureItem()
{
    m_tick.stop();
    // The node is owned by the scene graph and destroyed on the render thread;
    // releaseResources() is the normal deletion point.
}

QObject *ProjectorTextureItem::controller() const
{
    return m_controller;
}

void ProjectorTextureItem::setController(QObject *controller)
{
    auto *projector = qobject_cast<ProjectorOutputController *>(controller);
    if (m_controller == projector)
        return;
    if (m_controller)
        disconnect(m_controller, nullptr, this, nullptr);
    m_controller = projector;
    if (m_controller) {
        connect(m_controller, &ProjectorOutputController::stateChanged, this,
                [this] {
                    setHasFrame(m_controller != nullptr
                                && m_controller->showing(m_slot));
                },
                Qt::QueuedConnection);
        // Same construction guard as TextureItem: scheduling a scene-graph sync from inside QML
        // construction races the window's first invalidation.
        ProjectorOutputController *armed = m_controller;
        QMetaObject::invokeMethod(this, [this, armed]() {
            if (m_controller != armed)
                return;
            qInfo().noquote() << "[projector] texture item armed | slot" << m_slot
                              << "| cadence" << projectorFps() << "fps";
            m_tick.setInterval(std::max(8, 1000 / projectorFps()));
            m_tick.start();
            update();
        }, Qt::QueuedConnection);
    } else {
        m_tick.stop();
        setHasFrame(false);
    }
    emit controllerChanged();
}

void ProjectorTextureItem::setSlot(int slot)
{
    if (m_slot == slot)
        return;
    m_slot = slot;
    emit slotChanged();
    update();
}

int ProjectorTextureItem::projectorFps() const
{
    // The projector cadence (docs/DESIGN-PROJECTOR.md §5: default 30 fps). The program ring
    // publishes every frame; a projector samples a slice of it. The cadence also matters while the
    // ring serves fewer consumers than there are windows: the slower each window asks, the fewer
    // frames collide on the one lease.
    static const int fps = [] {
        bool ok = false;
        const int parsed = qEnvironmentVariableIntValue("FERROUS_PROJECTOR_RING_FPS", &ok);
        return (ok && parsed >= 1 && parsed <= 240) ? parsed : 30;
    }();
    return fps;
}

void ProjectorTextureItem::onTick()
{
    ProjectorOutputController *controller = m_controller;
    if (!controller)
        return;

    QQuickWindow *w = window();
    // Qt's exposure state is part of "on screen": a minimised/hidden project window keeps
    // `visible == true`, and this is also what withdraws its ring while nothing can show it.
    bool exposed = w && w->isVisible() && isVisible()
                   && w->visibility() != QWindow::Minimized
                   && w->visibility() != QWindow::Hidden;
    if (exposed) {
        if (w->isExposed())
            m_sawExposed = true;
        else
            exposed = !m_sawExposed; // first paint of a fresh window: not an occlusion
    }
    // Report at the projector's own cadence (30 Hz) so the controller can withdraw or re-request
    // the shared ring on the transition; it is an atomic store unless the state changed.
    controller->noteWindowExposed(m_slot, exposed);
    // Demand (the window is on screen and not minimised) comes from the controller's atomic; the
    // item's own visibility is the same condition one level down.
    if (!exposed || !controller->demandSignal(m_slot))
        return;

    // The controller sets `showing` from the frame counter (and at once from noteFrame), so a
    // 33 ms poll is enough to hide the no-signal notice as soon as a picture exists without waiting
    // for the 250 ms state tick.
    setHasFrame(controller->showing(m_slot));

    // This window drives its own repaint at the projector cadence instead of joining the shared
    // 16 ms preview driver. That is deliberate: the driver ticks the Preview dock's item in the
    // same event-loop turn, so both would ask for a lease at the same instant - which only matters
    // while the ring serves one consumer, and is exactly the collision the per-window consumer
    // count removes. A 30 Hz timer that is not phase-locked to the driver also keeps the windows
    // apart on the frames they do share.
    update();
}

void ProjectorTextureItem::setHasFrame(bool hasFrame)
{
    if (m_hasFrame == hasFrame)
        return;
    m_hasFrame = hasFrame;
    emit hasFrameChanged();
}

QSGNode *ProjectorTextureItem::updatePaintNode(QSGNode *oldNode, UpdatePaintNodeData *)
{
    auto *node = static_cast<ProjectorTextureNode *>(oldNode);
    QQuickWindow *w = window();

    // A window's scene-graph wrapper belongs to its RHI, so it cannot be reused across windows.
    if (node && node->window() != w)
        node = nullptr;

    if (!node) {
        node = new ProjectorTextureNode(this, m_controller, m_slot, w);
        node->setOwnsTexture(false);
        node->setFiltering(QSGTexture::Linear);
    }
    m_node = node;

    if (w && !m_connectedRenderSignals.exchange(true)) {
        // Direct connections: these run on the scene-graph render thread. The shared fence is
        // waited on before Qt records its draws and signalled from afterFrameEnd, after the frame
        // has been submitted.
        connect(w, &QQuickWindow::beforeRendering, this,
                [this, w] {
                    if (m_node && m_node->window() == w)
                        m_node->waitFrame();
                },
                Qt::DirectConnection);
        connect(w, &QQuickWindow::afterFrameEnd, this,
                [this, w] {
                    if (m_node && m_node->window() == w)
                        m_node->finishFrame();
                },
                Qt::DirectConnection);
        qInfo().noquote() << "[projector] connected beforeRendering/afterFrameEnd | window" << m_slot;
    }

    node->setRect(QRectF(0.0, 0.0, width(), height()));

    if (!w || width() < 1.0 || height() < 1.0)
        return node;

    ProjectorOutputController *controller = m_controller;
    // A picture that is not live must not sit in the window as if it were: an empty rect draws
    // nothing, which reveals the no-signal notice beneath. The item stays visible (and keeps
    // acquiring), so a stall recovers by itself.
    const bool live = controller && controller->showing(m_slot);
    node->setRect(live ? QRectF(0.0, 0.0, width(), height()) : QRectF());

    if (!controller || !controller->demandSignal(m_slot))
        return node; // paused: the last frame is kept, but only while live

    EngineBridge *bridge = controller->bridge();
    QRhi *rhi = w->rhi();
    if (!bridge || !rhi || rhi->backend() != QRhi::D3D11 || !bridge->previewSharedResolved())
        return node;

    QString error;
    if (!node->ensureDevice(w, &error)) {
        static bool warnedDevice = false;
        if (!warnedDevice) {
            warnedDevice = true;
            qWarning().noquote() << "[projector] consumer unavailable:" << error;
        }
        return node;
    }

    // The projector cadence. A skipped acquire is not a dropped lease: nothing is held between
    // frames, so the ceiling only decides how often this window asks for the ring.
    const qint64 now = steadyNowMs();
    const qint64 interval = qint64(std::max(8, 1000 / std::max(1, projectorFps()) - 4));
    if (m_gateMs > 0 && (now - m_gateMs) < interval)
        return node;

    // The producing adapter is known from an earlier lease and is not ours: the shared texture and
    // fence cannot be opened here, and every acquire would take a lease this device cannot sign
    // free (the producer then waits on that slot forever). Stop acquiring and let the card say so.
    if (node->luidKnown() && !node->luidMatches(node->engineLuid())) {
        controller->noteLuidMismatch(m_slot, node->engineLuid(), node->qtLuid());
        return node;
    }

    FerrousSharedPreview preview{};
    const qint32 code = controller->acquire(m_slot, &preview);
    if (code != FERROUS_OK) {
        // FERROUS_E_AGAIN is contention, not an error: the ring was serving another window at
        // that instant (it serves one lease per consumer, and the request is at one consumer until
        // EngineBridge passes the window count). Keep the last program frame through it, and keep
        // the counter for the state text.
        controller->noteAcquireFailure(m_slot, code);
        return node;
    }
    m_gateMs = now;

    // From here the lease is this window's: every exit closes it out on the acquired fence. A lease
    // that is released without free_value would leave the producer's staged GPU wait unsatisfied.
    if (preview.generation == 0 || preview.texture_handle == nullptr
        || preview.fence_handle == nullptr) {
        node->abandonLease(preview);
        return node;
    }
    node->noteEngineLuid(preview.adapter_luid);
    if (!node->luidMatches(preview.adapter_luid)) {
        controller->noteLuidMismatch(m_slot, preview.adapter_luid, node->qtLuid());
        node->abandonLease(preview);
        return node;
    }

    ProjectorTextureNode::Slot *ringSlot = node->ensureSlot(preview, w, rhi, &error);
    if (!ringSlot) {
        qWarning().noquote() << "[projector] slot import failed:" << error;
        controller->noteAcquireFailure(m_slot, FERROUS_E_ENGINE);
        node->abandonLease(preview);
        return node;
    }

    node->beginFrame(preview, ringSlot);
    node->noteSuccess();
    controller->noteFrame(m_slot, preview);
    setHasFrame(true);

    // Per window, not a process-wide static: a second projector's first frame at a generation is
    // evidence too (PROJECTOR-OUTPUT.md §6 expects "generation -> N" per window).
    if (m_loggedGeneration != preview.generation) {
        m_loggedGeneration = preview.generation;
        qInfo().noquote() << "[projector] shared frame" << preview.width << "x" << preview.height
                          << "BGRA8 gen" << preview.generation << "slot" << preview.slot
                          << "consumer" << preview.consumer_index << "/" << preview.consumers
                          << "signal" << preview.signal_value << "free" << preview.free_value
                          << "window" << m_slot;
    }
    return node;
}

void ProjectorTextureItem::onNodeDestroyed(ProjectorTextureNode *node)
{
    if (m_node == node)
        m_node = nullptr;
}

void ProjectorTextureItem::releaseResources()
{
    qInfo().noquote() << "[projector] releaseResources | slot" << m_slot;
    if (m_node) {
        m_node->destroyNow();
        delete m_node;
        m_node = nullptr;
    }
}
