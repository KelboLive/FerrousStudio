#include "sharedpreviewcontroller.h"
#include "enginebridge.h"
#include "enginepreviewsource.h"
#include "videoproducer.h"

#include <QDebug>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>

SharedPreviewController::SharedPreviewController(EngineBridge *bridge, QObject *parent)
    : QObject(parent)
    , m_bridge(bridge)
{
    m_started.start();

    // The local gradient starts immediately: it is both the first-paint path
    // and the warm fallback while the engine starts or its shared ring is
    // unsupported. TextureItem resizes it to the real item size in physical
    // pixels.
    m_local = new VideoProducer(this);
    m_local->start(960, 540, VideoProducer::Format::Bgra8);

    // The engine consumer only probes once the FFI reports a ready engine. It
    // owns no D3D objects itself; TextureItem does the import on Qt's device.
    m_engine = new EnginePreviewSource(bridge, this);

    // The device epoch/recovery state (M2 stage 5) arrives on EngineBridge's
    // existing 1 Hz stats fold. Fold it immediately on change; the preview tick
    // below also folds, which is what retries a pending ring re-open.
    if (m_bridge) {
        connect(m_bridge, &EngineBridge::gpuChanged, this,
                &SharedPreviewController::foldGpuState);
        // The shell's one exposure signal (AUDIT-PREVIEW C5): the ring is a request, and a request
        // nothing can show keeps the engine composing. Withdraw it while the window is not exposed
        // and re-issue the show request on the transition.
        connect(m_bridge, &EngineBridge::previewExposureChanged, this,
                [this](bool exposed) { setWindowExposed(exposed); });
        setWindowExposed(m_bridge->previewExposed());
    }
    foldGpuState();

    m_statsTimer.setInterval(250);
    connect(&m_statsTimer, &QTimer::timeout, this, &SharedPreviewController::onStatsTick);
    m_statsTimer.start();
}

QString SharedPreviewController::formatName() const
{
    if (m_enginePath)
        return QStringLiteral("BGRA8");
    return m_local ? m_local->formatName() : QStringLiteral("unknown");
}

QObject *SharedPreviewController::producer() const
{
    if (m_enginePath && m_engine)
        return m_engine;
    return m_local;
}

QObject *SharedPreviewController::localProducer() const
{
    return m_local;
}

QObject *SharedPreviewController::engineProducer() const
{
    return m_engine;
}

quint64 SharedPreviewController::generation() const
{
    if (m_enginePath && m_engine)
        return m_engine->generation();
    return m_local ? m_local->frameSerial() : 0;
}

int SharedPreviewController::width() const
{
    if (m_enginePath && m_engine)
        return m_engine->width();
    return m_local ? m_local->width() : 0;
}

int SharedPreviewController::height() const
{
    if (m_enginePath && m_engine)
        return m_engine->height();
    return m_local ? m_local->height() : 0;
}

QString SharedPreviewController::pathText() const
{    if (!m_enabled)
        return QStringLiteral("preview disabled");
    // The stats line is the manual test's evidence: name the exposure pause instead of reporting a
    // fallback the pane was told to stop.
    if (!m_windowExposed)
        return QStringLiteral("paused (window not exposed)");
    if (m_enginePath)
        return QStringLiteral("engine shared texture");
    if (m_engine) {
        if (m_engine->luidMismatch())
            return QStringLiteral("local gradient (engine LUID mismatch)");
        if (m_engine->deviceFailed())
            return QStringLiteral("local gradient (engine device error)");
        if (m_engine->unsupported())
            return QStringLiteral("local gradient (engine shared unavailable)");
        return QStringLiteral("local gradient (engine shared starting)");
    }
    return QStringLiteral("local gradient");
}

void SharedPreviewController::setEnabled(bool enabled)
{
    if (m_enabled == enabled)
        return;
    m_enabled = enabled;

    // The feature switch is ANDed with what the pane can actually show: enabling the preview while
    // the window is not exposed must not start a producer nothing can display.
    const bool request = enabled && paneShown();
    if (m_engine)
        m_engine->setEnabled(request);

    // The engine's CPU preview is work, not a safety net. Only a pane that is on screen may ask for
    // it, and only when the shared ring is not the source; a disabled feature means the native
    // child-HWND fallback draws, and that path does read CPU frames.
    applyCpuPreview(paneShown() && !ringIsSource(), true);

    if (!m_local) {
        emit enabledChanged();
        return;
    }

    if (request) {
        if (!m_local->isRunning()) {
            const int w = m_local->width() > 0 ? m_local->width() : 960;
            const int h = m_local->height() > 0 ? m_local->height() : 540;
            m_local->start(w, h, m_local->format());
        } else {
            m_local->setPaused(false);
        }
        m_statusText = QStringLiteral("shared texture starting");
    } else {
        m_local->setPaused(true);
        m_active = false;
        m_enginePath = false;
        m_statusText = QStringLiteral("shared texture paused");
    }

    qInfo().noquote() << "[shared-preview]"
                      << (enabled ? "enabled (engine shared + local fallback)"
                                  : "disabled");
    emit enabledChanged();
    emit producerChanged();
    emit statsChanged();
}

void SharedPreviewController::setPaneVisible(bool visible)
{
    if (m_paneVisible == visible)
        return;
    m_paneVisible = visible;
    applyPaneState();

    qInfo().noquote() << "[shared-preview] pane" << (visible ? "shown" : "hidden")
                      << "| ring"
                      << ((m_engine && m_engine->enabled()) ? "requested" : "withdrawn")
                      << "| window" << (m_windowExposed ? "exposed" : "occluded");
    emit paneVisibleChanged();
}

void SharedPreviewController::setWindowExposed(bool exposed)
{
    if (m_windowExposed == exposed)
        return;
    m_windowExposed = exposed;
    applyPaneState();

    qInfo().noquote() << "[shared-preview] window" << (exposed ? "exposed" : "not exposed")
                      << "| pane" << (m_paneVisible ? "shown" : "hidden")
                      << "| ring"
                      << ((m_engine && m_engine->enabled()) ? "requested" : "withdrawn");
    emit windowExposedChanged();
}

// One place for the pane's request state. `paneShown()` is the dock's visibility *and* the window's
// exposure: while either is false the ring is withdrawn and the local 60 Hz producer is paused, and
// when both are true again the same setEnabled(true) path runs that a freshly shown dock runs, so
// the engine publishes a new generation and the pane paints it.
void SharedPreviewController::applyPaneState()
{
    const bool shown = paneShown();

    // Evidence hook (FERROUS_KEEP_RING=1): keep the ring requested while nothing can show it, so
    // the unheld-ring cost can be measured. Never set in normal use; it deliberately also bypasses
    // the exposure gate.
    static const bool keepRing = qEnvironmentVariableIsSet("FERROUS_KEEP_RING");
    const bool request = m_enabled && (shown || keepRing);
    if (m_engine)
        m_engine->setEnabled(request);

    // The local gradient is a 60 Hz D3D11 producer; it must not run for a pane nobody can see.
    if (m_local) {
        if (request) {
            if (!m_local->isRunning()) {
                const int w = m_local->width() > 0 ? m_local->width() : 960;
                const int h = m_local->height() > 0 ? m_local->height() : 540;
                m_local->start(w, h, m_local->format());
            } else {
                m_local->setPaused(false);
            }
        } else {
            m_local->setPaused(true);
        }
    }

    applyCpuPreview(shown && !ringIsSource(), true);

    if (shown) {
        m_statusText = QStringLiteral("shared texture starting");
    } else {
        m_active = false;
        m_enginePath = false;
        m_statusText = m_windowExposed
                           ? QStringLiteral("shared texture paused")
                           : QStringLiteral("preview paused (window not exposed)");
    }

    emit producerChanged();
    emit statsChanged();
}

bool SharedPreviewController::ringIsSource() const
{
    if (!m_enabled || !m_engine || m_nativeRequested)
        return false;
    // An unsupported/mismatched ring already fell back, and a stale "supported"
    // flag is not enough: without a live producer there is nothing to draw.
    if (m_engine->luidMismatch() || m_engine->deviceFailed() || m_engine->unsupported())
        return false;
    return m_engine->supported();
}

void SharedPreviewController::applyCpuPreview(bool wanted, bool force)
{
    if (!m_bridge || m_cpuPreview == -2)
        return;
    // A starting handle has no preview config to apply; every call returns E_AGAIN until it is ready.
    // The 250 ms tick retries, so nothing is lost by waiting.
    if (!m_bridge->ready())
        return;
    const int target = wanted ? 1 : 0;
    if (!force && m_cpuPreview == target)
        return;

    // The vertical flag is deliberately off: this shell has no CPU consumer for the vertical
    // canvas. The V dock draws the shared ring when it is live and its schematic otherwise, and
    // `ferrous_preview_copy_rgba` is still a stub. Passing `wanted` for both made the engine
    // compose and read back a 720-px vertical picture every frame even when the vertical ring
    // (or nothing at all) was showing it. Only the egui shell consumes CPU vertical frames.
    const qint32 code = m_bridge->previewSetConfig(wanted, false);
    if (code == FERROUS_E_UNSUPPORTED) {
        // Older DLL: keep the engine's default (CPU preview on) and never spam.
        m_cpuPreview = -2;
        qWarning().noquote()
            << "[preview-config] ferrous_preview_set_config is missing; the engine keeps"
               " its default CPU preview (1280 px compose + read-back)";
        return;
    }
    if (code != FERROUS_OK) {
        // Not running / busy / again: the 250 ms tick retries. The engine's
        // default is CPU-on, which is also the safe side for a fallback.
        return;
    }
    m_cpuPreview = target;
    qInfo().noquote() << "[preview-config] engine CPU preview"
                      << (wanted ? "on (a fallback may read its frames)"
                                 : "off (shared ring is the source; no compose/read-back)")
                      << "| vertical CPU off (its ring or the schematic is the source)";
}

void SharedPreviewController::setFormat(const QString &name)
{
    if (!m_local)
        return;

    const QString key = name.trimmed().toLower();
    if (key == QStringLiteral("rgba16f"))
        m_local->setFormat(VideoProducer::Format::Rgba16f);
    else if (key == QStringLiteral("rgba8"))
        m_local->setFormat(VideoProducer::Format::Rgba8);
    else
        m_local->setFormat(VideoProducer::Format::Bgra8);

    qInfo().noquote() << "[shared-preview] local producer format ->"
                      << m_local->formatName()
                      << (m_enginePath ? "(engine shared path stays BGRA8)"
                                       : QString());
    emit statsChanged();
}

void SharedPreviewController::foldGpuState()
{
    const bool available = m_bridge != nullptr && m_bridge->gpuAvailable();
    const quint64 epoch = m_bridge != nullptr ? m_bridge->gpuEpoch() : 0;
    const int resets = m_bridge != nullptr ? m_bridge->gpuResets() : 0;
    const bool recovering = m_bridge != nullptr && m_bridge->gpuRecovering();
    const bool cpuFallback = m_bridge != nullptr && m_bridge->gpuCpuFallback();
    const QString reason = m_bridge != nullptr ? m_bridge->gpuReason() : QString();

    // The consumer follows the epoch: an epoch change records the generation it
    // was drawing (dead with the old device) and re-acquires once the rebuild
    // has published. While recovering it only keeps the last frame.
    if (m_engine)
        m_engine->noteGpuState(epoch, recovering);
    if (m_engine && cpuFallback)
        // The rebuild itself says there is no ring behind this epoch (compositor creation failed):
        // nothing to re-open, so the banner can clear at once instead of waiting for an acquire
        // that can only answer unsupported.
        m_engine->noteNoRing(reason);

    const bool reopen = m_engine != nullptr && m_engine->reopenPending();
    const bool bannerVisible = available && (recovering || reopen);
    const QString bannerText = recovering
                                   ? QStringLiteral("GPU reset — recovering")
                                   : QStringLiteral("GPU reset — re-opening preview");

    QString detail;
    if (!reason.isEmpty())
        detail = reason;
    if (epoch != 0) {
        if (!detail.isEmpty())
            detail += QStringLiteral(" · ");
        detail += QStringLiteral("epoch %1").arg(epoch);
        if (resets > 0)
            detail += QStringLiteral(" · %1 reset(s)").arg(resets);
    }

    const bool changed = available != m_gpuAvailable || epoch != m_gpuEpoch
                         || resets != m_gpuResets || recovering != m_gpuRecovering
                         || cpuFallback != m_gpuCpuFallback || reason != m_gpuReason
                         || bannerVisible != m_gpuBannerVisible
                         || bannerText != m_gpuBannerText
                         || detail != m_gpuBannerDetail;
    m_gpuAvailable = available;
    m_gpuEpoch = epoch;
    m_gpuResets = resets;
    m_gpuRecovering = recovering;
    m_gpuCpuFallback = cpuFallback;
    m_gpuReason = reason;
    m_gpuBannerVisible = bannerVisible;
    m_gpuBannerText = bannerVisible ? bannerText : QString();
    m_gpuBannerDetail = bannerVisible ? detail : QString();

    if (changed)
        emit gpuStateChanged();
}

bool SharedPreviewController::gpuReopenPending() const
{
    return m_engine != nullptr && m_engine->reopenPending();
}

int SharedPreviewController::gpuReopenCount() const
{
    return m_engine != nullptr ? m_engine->reopenCount() : 0;
}

quint64 SharedPreviewController::gpuOpenGeneration() const
{
    if (!m_engine)
        return 0;
    // The highest generation the consumer is known to have opened: the probe
    // acquire after the rebuild, or a frame report from the render thread
    // (whichever is newer).
    return qMax(m_engine->reopenedGeneration(), m_engine->generation());
}

bool SharedPreviewController::verifyInjectGpuStats(int epoch, bool recovering,
                                                   bool cpuFallback,
                                                   const QString &reason, int resets)
{
    if (m_bridge && !m_verifyGpuHold) {
        // Keep the live 1 Hz fold from overwriting the injected state between
        // verify ticks; the run releases it with verifyReleaseGpuHold().
        m_verifyGpuHold = true;
        m_bridge->setGpuStatsVerifyHold(true);
    }
    QJsonObject gpu;
    gpu.insert(QStringLiteral("epoch"), qMax(1, epoch));
    gpu.insert(QStringLiteral("resets"), resets >= 0 ? resets : m_gpuResets);
    gpu.insert(QStringLiteral("recovering"), recovering);
    gpu.insert(QStringLiteral("cpu_fallback"), cpuFallback);
    gpu.insert(QStringLiteral("reason"),
               reason.isEmpty() ? QJsonValue(QJsonValue::Null) : QJsonValue(reason));

    // A complete stats document, not just the group: the parser also checks
    // that the engine is running (a busy/starting document carries startup
    // defaults and must not clear a real banner).
    QJsonObject root;
    root.insert(QStringLiteral("state"), QStringLiteral("running"));
    root.insert(QStringLiteral("ready"), true);
    root.insert(QStringLiteral("gpu"), gpu);
    root.insert(QStringLiteral("fps"), 60.0);

    const bool present = m_bridge != nullptr
                         && m_bridge->injectStatsJsonForVerify(QString::fromUtf8(
                                QJsonDocument(root).toJson(QJsonDocument::Compact)));
    foldGpuState();
    return present;
}

void SharedPreviewController::verifyReleaseGpuHold()
{
    if (!m_bridge || !m_verifyGpuHold)
        return;
    m_verifyGpuHold = false;
    m_bridge->setGpuStatsVerifyHold(false);
    foldGpuState();
}

quint64 SharedPreviewController::verifyNoteEngineFrame(quint64 generation)
{
    if (!m_engine)
        return 0;
    // The same report TextureItem makes on the scene-graph render thread after
    // it opened the texture of `generation`; only atomics are touched.
    m_engine->noteFrame(++m_verifySerial, 1920, 1080, 0, generation);
    foldGpuState();
    emit statsChanged();
    return m_engine->generation();
}

QString SharedPreviewController::gpuReport() const
{
    QString text = QStringLiteral("gpu_available=%1 epoch=%2 resets=%3 recovering=%4 "
                                  "cpu_fallback=%5 banner=%6 reason=%7")
                       .arg(m_gpuAvailable ? 1 : 0)
                       .arg(m_gpuEpoch)
                       .arg(m_gpuResets)
                       .arg(m_gpuRecovering ? 1 : 0)
                       .arg(m_gpuCpuFallback ? 1 : 0)
                       .arg(m_gpuBannerVisible ? 1 : 0)
                       .arg(m_gpuReason.isEmpty() ? QStringLiteral("-") : m_gpuReason);
    if (m_engine)
        text += QStringLiteral(" | %1").arg(m_engine->reopenText());
    return text;
}

void SharedPreviewController::onStatsTick()
{
    if (!m_local)
        return;

    // Device epoch/recovery: fold the last stats sample and retry a pending
    // ring re-open. Same 250 ms cadence as the rest of these readouts.
    foldGpuState();

    // A new engine handle starts from the default preview config: re-send ours.
    if (m_bridge) {
        const quint64 epoch = m_bridge->engineEpoch();
        if (epoch != m_cpuPreviewEpoch) {
            m_cpuPreviewEpoch = epoch;
            m_cpuPreview = -1;
        }
    }

    const bool engineActive = m_enabled && m_engine && m_engine->active();
    const bool pathChanged = engineActive != m_enginePath;
    m_enginePath = engineActive;

    // The pane draws exactly one producer. While the engine ring is the source, the local BGRA
    // gradient is not on screen: pausing it stops a 60 Hz D3D11 render for a texture nobody samples.
    // It is resumed the moment the path falls back (engine stalled/unsupported/disabled) and the
    // pane can be seen, so the fallback still has frames.
    if (pathChanged && m_local) {
        if (m_enginePath || !paneShown()) {
            m_local->setPaused(true);
        } else if (m_enabled) {
            m_local->setPaused(false);
        }
    }

    if (!m_windowExposed) {
        // Nothing can show the picture: the producer was withdrawn by applyPaneState, so the readout
        // is the paused state rather than a stalled fallback.
        m_fps = 0.0;
        m_active = false;
        m_statusText = QStringLiteral("preview paused (window not exposed)");
    } else if (m_enginePath) {
        m_fps = m_engine->fps();
        m_producerInfo = m_engine->detail();
        m_active = true;
        m_statusText = m_engine->statusText();
    } else {
        m_fps = m_local->fps();
        m_producerInfo = m_local->info();
        m_active = m_enabled && m_local->frames() > 0;

        if (!m_enabled) {
            m_statusText = QStringLiteral("shared texture paused");
        } else if (m_active) {
            m_statusText = QStringLiteral("local gradient · %1 fps")
                               .arg(m_fps, 0, 'f', 0);
        } else if (m_local->isRunning()) {
            m_statusText = QStringLiteral("local gradient waiting for first frame");
        } else {
            m_statusText = QStringLiteral("local gradient producer stopped");
        }

        if (m_enabled && m_engine) {
            if (m_engine->unsupported())
                m_statusText += QStringLiteral(" · engine shared unavailable");
            else if (m_engine->luidMismatch())
                m_statusText += QStringLiteral(" · engine LUID mismatch");
            else if (m_engine->serial() == 0)
                m_statusText += QStringLiteral(" · engine shared starting");
            else
                m_statusText += QStringLiteral(" · engine shared stalled");
        }
    }

    if (pathChanged) {
        qInfo().noquote() << "[shared-preview] active path ->" << pathText()
                          << "| engine:" << (m_engine ? m_engine->statusText()
                                                      : QStringLiteral("none"))
                          << "| local frames:" << m_local->frames();
        emit producerChanged();
    }

    // Last-resort fallback: neither the engine ring nor the local D3D11
    // producer has produced a frame. The child-HWND path still works. Never while nothing can show
    // it: an occluded/hidden pane must not open the native fallback either.
    if (paneShown() && !m_nativeRequested && m_enabled && m_started.elapsed() > 6000
        && !m_enginePath && m_local->frames() == 0
        && (!m_engine || !m_engine->supported())) {
        m_nativeRequested = true;
        qWarning().noquote()
            << "[shared-preview] no GPU texture frames; requesting child-HWND fallback";
        emit nativeFallbackRequested();
    }

    // Only the shared ring avoids the CPU preview. Everything else (local
    // gradient, native child fallback, disabled pane, unsupported/LUID-mismatch
    // ring) may need the engine's CPU frames, so they are on before use.
    // Only the shared ring avoids the CPU preview, and only while the pane is on screen: a hidden
    // or occluded pane wants neither path.
    applyCpuPreview(paneShown() && !ringIsSource());

    qInfo().noquote()
        << QStringLiteral("[shared-preview-stats] path=%1 fps=%2 frames=%3 size=%4x%5 "
                          "format=%6 gen=%7 active=%8")
               .arg(pathText())
               .arg(m_fps, 0, 'f', 2)
               .arg(m_enginePath ? m_engine->serial() : m_local->frames())
               .arg(m_enginePath ? m_engine->width() : m_local->width())
               .arg(m_enginePath ? m_engine->height() : m_local->height())
               .arg(formatName())
               .arg(m_enginePath ? m_engine->generation() : m_local->frameSerial())
               .arg(m_active ? 1 : 0);
    emit statsChanged();
}
