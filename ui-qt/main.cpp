#include "docklayoutcontroller.h"
#include "a11yprobe.h"
#include "autotunebridge.h"
#include "clipboardbridge.h"
#include "configbridge.h"
#include "controlsbridge.h"
#include "diagnosticsbridge.h"
#include "enginebridge.h"
#include "filtersbridge.h"
#include "hotkeysbridge.h"
#include "mixerbridge.h"
#include "migratebridge.h"
#include "multiviewbridge.h"
#include "obsimportbridge.h"
#include "preflightbridge.h"
#include "previewcontroller.h"
#include "profilestore.h"
#include "remotebridge.h"
#include "sharedpreviewcontroller.h"
#include "soundboardstore.h"
#include "statsbridge.h"
#include "studiobridge.h"
#include "textscalebridge.h"
#include "tiktokbridge.h"
#include "traycontroller.h"
#include "updatebridge.h"
#include "verticalbridge.h"
#include "verticalpreviewcontroller.h"
#include "vst3bridge.h"
#include "webviewhost.h"

#include <kddockwidgets/Config.h>
#include <kddockwidgets/KDDockWidgets.h>
#include <kddockwidgets/core/ViewFactory.h>
#include <kddockwidgets/qtquick/Platform.h>
#include <kddockwidgets/qtquick/ViewFactory.h>

#include <QApplication>
#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFont>
#include <QFontDatabase>
#include <QGuiApplication>
#include <QIcon>
#include <QLibraryInfo>
#include <QPalette>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QScreen>
#include <QSGRendererInterface>
#include <QStandardPaths>

#include <QDebug>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QTimer>

#include <objbase.h>
#include <windows.h>
#include <dwmapi.h>
#include <psapi.h>

#pragma comment(lib, "psapi.lib")

// Evidence for the commit-exhaustion investigation (docs/wip/leak/): one line at startup and one at
// shutdown showing this process's private commit next to the *system* commit and kernel pools. A
// private figure that returns to baseline while the system figure stays high means the charge is not
// our heap (driver/kernel or a foreign process), which a working-set column cannot show.
static void logCommit(const char *where)
{
    if (!qEnvironmentVariableIsSet("FERROUS_COMMIT_LOG"))
        return;
    PROCESS_MEMORY_COUNTERS_EX pmc {};
    if (!GetProcessMemoryInfo(GetCurrentProcess(),
                              reinterpret_cast<PROCESS_MEMORY_COUNTERS *>(&pmc), sizeof(pmc)))
        return;
    PERFORMANCE_INFORMATION pi { sizeof(PERFORMANCE_INFORMATION) };
    if (!GetPerformanceInfo(&pi, sizeof(pi)))
        return;
    const double mb = 1.0 / (1024.0 * 1024.0);
    qInfo().noquote() << "[commit]" << where
                      << "private" << (pmc.PrivateUsage * mb)
                      << "peak" << (pmc.PeakPagefileUsage * mb)
                      << "ws" << (pmc.WorkingSetSize * mb)
                      << "| system committed" << (double(pi.CommitTotal) * pi.PageSize * mb)
                      << "/" << (double(pi.CommitLimit) * pi.PageSize * mb)
                      << "pagedpool" << (double(pi.KernelPaged) * pi.PageSize * mb)
                      << "nonpagedpool" << (double(pi.KernelNonpaged) * pi.PageSize * mb);
}

namespace {

// Prefer the Windows 11 variable faces, then classic Segoe UI. The fonts are
// system files today (app/src/fonts.rs), so we only touch QFontDatabase when a
// family is not already installed.
QString resolveUiFont()
{
    const QStringList installed = QFontDatabase::families();
    const QStringList preferred = {
        QStringLiteral("Segoe UI Variable Text"),
        QStringLiteral("Segoe UI"),
    };

    for (const QString &family : preferred) {
        if (installed.contains(family, Qt::CaseInsensitive))
            return family;
    }

    const QStringList fontFiles = {
        QStringLiteral("C:/Windows/Fonts/SegUIVar.ttf"),
        QStringLiteral("C:/Windows/Fonts/segoeui.ttf"),
    };
    for (const QString &file : fontFiles) {
        if (!QFileInfo::exists(file))
            continue;
        const int id = QFontDatabase::addApplicationFont(file);
        if (id < 0)
            continue;
        const QStringList families = QFontDatabase::applicationFontFamilies(id);
        if (!families.isEmpty())
            return families.constFirst();
    }

    return QGuiApplication::font().family();
}

QString monoFamily()
{
    const QStringList installed = QFontDatabase::families();
    if (installed.contains(QStringLiteral("Cascadia Mono"), Qt::CaseInsensitive))
        return QStringLiteral("Cascadia Mono");
    if (installed.contains(QStringLiteral("Consolas"), Qt::CaseInsensitive))
        return QStringLiteral("Consolas");
    return QFontDatabase::systemFont(QFontDatabase::FixedFont).family();
}

// Windows' "Show animations in Windows" switch (Settings > Accessibility >
// Visual effects). Qt does not expose it, so the shell reads it once and hands
// it to Theme.reduceMotion, which zeroes Theme.animMs. A 0 ms Behavior still
// applies its final value, so nothing changes geometry — it only stops the
// colour/motion transitions the accessibility pass is required to honour.
bool osAnimationsEnabled()
{
    BOOL enabled = TRUE;
    if (SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &enabled, 0))
        return enabled != FALSE;
    return true;
}

// Dark native caption. The title bar and resize frame follow the Windows
// theme, so on a light desktop the graphite shell wears a white caption and
// frame band (sampled #f3f3f3 in the verify capture). DWMWA_USE_IMMERSIVE_
// DARK_MODE flips it per window; attribute 20 is Win10 2004+, 19 the 1809/
// 1903 spelling. Failure is cosmetic only (the caption stays light), so it
// is logged and ignored.
void applyDarkCaption(HWND hwnd)
{
    if (hwnd == nullptr)
        return;
    const BOOL dark = TRUE;
    HRESULT hr = DwmSetWindowAttribute(hwnd, 20 /* DWMWA_USE_IMMERSIVE_DARK_MODE */,
                                       &dark, sizeof(dark));
    if (FAILED(hr))
        hr = DwmSetWindowAttribute(hwnd, 19, &dark, sizeof(dark));
    if (FAILED(hr))
        qWarning().noquote() << "[caption] immersive dark mode unavailable (hr=0x"
                             << QString::number(static_cast<qulonglong>(hr), 16) << ")";
}

// Dock chrome: KDDW's Qt Quick title bar and tab strip are SystemPalette-driven QML that the
// shell cannot restyle from Main.qml. The factory points KDDW at our own files (they derive from
// KDDW's TitleBarBase / TabBarBase, the documented route for custom title bars). If the module
// resource is not where QTP0001 puts it, the stock KDDW file is used, so a wrong path degrades
// to the old look instead of removing the title bar.
class FerrousViewFactory : public KDDockWidgets::QtQuick::ViewFactory
{
public:
    QUrl titleBarFilename() const override
    {
        return pick(QStringLiteral("FerrousTitleBar.qml"),
                    KDDockWidgets::QtQuick::ViewFactory::titleBarFilename());
    }

    QUrl tabbarFilename() const override
    {
        return pick(QStringLiteral("FerrousTabBar.qml"),
                    KDDockWidgets::QtQuick::ViewFactory::tabbarFilename());
    }

    // The stock DockWidgetView is a colorless Rectangle (opaque white); with
    // our rounded panels it showed as white wedges in the corner cut-outs.
    QUrl dockwidgetFilename() const override
    {
        return pick(QStringLiteral("FerrousDockWidgetView.qml"),
                    KDDockWidgets::QtQuick::ViewFactory::dockwidgetFilename());
    }

    // The mockup's studio grid (.studio: gap 1 px, background var(--line)) is a
    // flush grid of flat cells separated by 1 px line-colour hairlines. KDDW's
    // stock separator is a 5 px systemPalette.window strip between group
    // frames; FerrousSeparator.qml paints the hairline instead. The thickness
    // itself is Config::setSeparatorThickness(1) below (startup-only).
    QUrl separatorFilename() const override
    {
        return pick(QStringLiteral("FerrousSeparator.qml"),
                    KDDockWidgets::QtQuick::ViewFactory::separatorFilename());
    }

    // The stock Group.qml is a transparent, 1 px systemPalette.mid-framed
    // rectangle with a 1 px content margin, so the window background showed
    // through the margin strip and the corner radius around every dock cell.
    // FerrousGroup.qml keeps the identical C++ wiring (groupCpp, titleBar/
    // tabbar loaders, stack layout, MDI resize helpers) and repaints: opaque
    // panel fill on the flat shells, transparent on Studio Glass (where the
    // guest panel supplies its own violet film), no frame, no radius.
    QUrl groupFilename() const override
    {
        return pick(QStringLiteral("FerrousGroup.qml"),
                    KDDockWidgets::QtQuick::ViewFactory::groupFilename());
    }

private:
    static QUrl pick(const QString &file, const QUrl &fallback)
    {
        const QString path = QStringLiteral(":/qt/qml/FerrousShell/") + file;
        if (QFile::exists(path))
            return QUrl(QStringLiteral("qrc") + path);
        qWarning().noquote() << "dock chrome:" << path << "not found, using KDDW's own";
        return fallback;
    }
};

} // namespace

int main(int argc, char *argv[])
{
    // WebView2 needs an STA apartment. Do this before QGuiApplication, which
    // also initialises OLE on Windows; the two calls compose.
    const HRESULT comHr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    const bool comReady = SUCCEEDED(comHr);

    // PassThrough keeps QML's manual sizes stable on 125/150/200% displays.
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    // The tray menu is QMenu/QAction based, which requires QApplication's widget
    // plumbing even though the shell itself draws everything in Qt Quick. The
    // QML style, palette and RHI choices below are unchanged.
    QApplication app(argc, argv);
    QGuiApplication::setApplicationName(QStringLiteral("Ferrous Studio Qt Shell"));
#ifdef FERROUS_APP_VERSION
    QGuiApplication::setApplicationVersion(QStringLiteral(FERROUS_APP_VERSION));
#else
    QGuiApplication::setApplicationVersion(QStringLiteral("dev"));
#endif
    QGuiApplication::setOrganizationName(QStringLiteral("Ferrous"));
    QGuiApplication::setOrganizationDomain(QStringLiteral("ferrous.studio"));
    // The exe icon (.rc) and the tray share one artwork file, registered as a Qt
    // resource below so QSystemTrayIcon and the taskbar use the same image.
    QGuiApplication::setWindowIcon(QIcon(QStringLiteral(":/ferrous.ico")));

    // KDDockWidgets has to know which frontend (and therefore which view
    // factory) to instantiate before the QML engine loads the module.
    KDDockWidgets::initFrontend(KDDockWidgets::FrontendType::QtQuick);

    auto dockFlags = KDDockWidgets::Config::self().flags();
    dockFlags |= KDDockWidgets::Config::Flag_AllowReorderTabs;
    dockFlags |= KDDockWidgets::Config::Flag_TabsHaveCloseButton;
    KDDockWidgets::Config::self().setFlags(dockFlags);
    // Owned by KDDW from here on (it must not be deleted by us).
    KDDockWidgets::Config::self().setViewFactory(new FerrousViewFactory());
    // Mockup grid parity: docks are separated by a single 1 px line-colour
    // hairline (FerrousSeparator.qml), not KDDW's default 5 px window-coloured
    // strip. Startup-only per KDDW's contract; also sets layoutSpacing, which
    // defaults to the separator thickness (the two describe the same gap).
    // Resize remains available on the 1 px strip; the dock frames no longer
    // add their own margins, so cells sit flush like the mockup's .studio grid.
    KDDockWidgets::Config::self().setSeparatorThickness(1);

    // The Qt Quick frontend has no segmented drop indicator in 2.5.1; keep the
    // working Classic indicator and log no unsupported-feature warnings.
    KDDockWidgets::Core::ViewFactory::s_dropIndicatorType =
        KDDockWidgets::DropIndicatorType::Classic;

    // Explicit D3D11 RHI. The preview is a separate D3D11 child swap chain, so
    // both sides stay on the same API family. Call before the first window.
    QQuickWindow::setGraphicsApi(QSGRendererInterface::Direct3D11);

    // Fully custom dark controls; Basic avoids a platform style that would add
    // its own hover/palette behaviour on top of Theme.qml.
    QQuickStyle::setStyle(QStringLiteral("Basic"));

    // KDDW's stock title bars and tabs read SystemPalette / the application
    // palette, which cannot be restyled from our QML. Seed it once with
    // Graphite's values (docs/mockups/ui-studio-v4.html :root) so the dock
    // chrome is never the Windows light palette; the Ferrous panes themselves
    // keep their own Theme colours. Every role KDDW or a Basic-style control
    // can read is set: leaving one out lets Qt fall back to the system value,
    // which is exactly how the Group border (QPalette::Mid) and the white
    // DockWidgetView leaked bright chrome into the dark shell.
    QPalette appPalette;
    appPalette.setColor(QPalette::Window, QColor(QStringLiteral("#0a0c15")));
    appPalette.setColor(QPalette::WindowText, QColor(QStringLiteral("#f4f7ff")));
    appPalette.setColor(QPalette::Base, QColor(QStringLiteral("#0a0c15")));
    appPalette.setColor(QPalette::AlternateBase, QColor(QStringLiteral("#10131d")));
    appPalette.setColor(QPalette::Text, QColor(QStringLiteral("#f4f7ff")));
    appPalette.setColor(QPalette::Button, QColor(QStringLiteral("#10131d")));
    appPalette.setColor(QPalette::ButtonText, QColor(QStringLiteral("#f4f7ff")));
    appPalette.setColor(QPalette::Highlight, QColor(QStringLiteral("#5f8bff")));
    appPalette.setColor(QPalette::HighlightedText, QColor(QStringLiteral("#07101f")));
    appPalette.setColor(QPalette::ToolTipBase, QColor(QStringLiteral("#10131d")));
    appPalette.setColor(QPalette::ToolTipText, QColor(QStringLiteral("#f4f7ff")));
    appPalette.setColor(QPalette::PlaceholderText, QColor(QStringLiteral("#7b8798")));
    // Group.qml's 1 px frame reads Mid; FloatingWindow/TitleBarButton read Dark.
    // Mid = the mockup's --line hairline, Dark = a dimmer edge on the same
    // ramp, Light/Midlight = the raise ramp, Shadow = pure black.
    appPalette.setColor(QPalette::Mid, QColor(QStringLiteral("#1b2133")));
    appPalette.setColor(QPalette::Dark, QColor(QStringLiteral("#141926")));
    appPalette.setColor(QPalette::Light, QColor(QStringLiteral("#191e26")));
    appPalette.setColor(QPalette::Midlight, QColor(QStringLiteral("#141926")));
    appPalette.setColor(QPalette::Shadow, QColor(QStringLiteral("#000000")));
    QGuiApplication::setPalette(appPalette);

    const QString uiFont = resolveUiFont();
    // Windows "Text size" (100..225 %). The same integer rule as Theme.scaled():
    // round(12 * percent / 100), so 100 % is the 12 px it always was.
    TextScaleBridge textScale;
    app.installNativeEventFilter(&textScale);
    const auto applyAppFont = [&textScale, &uiFont]() {
        QFont appFont(uiFont);
        // 12 px matches Theme.fontBody at 100 % (the ramp is integer pixels
        // only; a fractional point size is legal here but inconsistent with
        // every QML declaration). This is what KDDW's tab bar and title bar
        // inherit, so it follows the text-size slider too.
        appFont.setPixelSize(qRound(12.0 * textScale.percent() / 100.0));
        QGuiApplication::setFont(appFont);
    };
    applyAppFont();
    QObject::connect(&textScale, &TextScaleBridge::percentChanged, &app, applyAppFont);
    qInfo() << "text size:" << textScale.percent() << "%";

    qInfo().noquote() << "font:" << uiFont << "| mono:" << monoFamily();
    qInfo() << "RHI: Direct3D11";

    const QStringList arguments = QCoreApplication::arguments();
    const bool verifyMode = arguments.contains(QStringLiteral("--verify"))
                            || arguments.contains(QStringLiteral("--verify-smoke"));
    const bool verifyRestoreMode = arguments.contains(QStringLiteral("--verify-restore"));
    const bool verifyBadMode = arguments.contains(QStringLiteral("--verify-bad"));
    const bool persistSeedMode = arguments.contains(QStringLiteral("--verify-persist"));
    const bool persistCheckMode = arguments.contains(QStringLiteral("--verify-persist-check"));
    const bool persistCrashMode = arguments.contains(QStringLiteral("--verify-persist-crash"));
    const bool persistMigrateMode = arguments.contains(QStringLiteral("--persist-migrate"));
    const bool persistMigrateCheckMode =
        arguments.contains(QStringLiteral("--persist-migrate-check"));
    const bool restoreMode = verifyMode || verifyRestoreMode || verifyBadMode
                             || persistSeedMode || persistCheckMode || persistCrashMode
                             || persistMigrateMode || persistMigrateCheckMode;
    const bool benchMode = arguments.contains(QStringLiteral("--bench"));
    const int persistArgIndex = arguments.indexOf(QStringLiteral("--expect-fps"));
    const int persistFps = (persistArgIndex >= 0 && persistArgIndex + 1 < arguments.size())
                               ? arguments.at(persistArgIndex + 1).toInt()
                               : 48;
    QString verifyDir = QDir(QCoreApplication::applicationDirPath())
                            .filePath(QStringLiteral("verify"));
    const int verifyDirIndex = arguments.indexOf(QStringLiteral("--verify-dir"));
    if (verifyDirIndex >= 0 && verifyDirIndex + 1 < arguments.size()) {
        verifyDir = arguments.at(verifyDirIndex + 1);
    }
    // Capture helpers resolve relative paths against the layout file's
    // directory, so normalise the evidence directory once instead of producing
    // doubled relative paths (verify/verify/…).
    verifyDir = QDir(verifyDir).absolutePath();

    // Lifecycle stress hooks: re-scan while async work is in flight and/or quit
    // while the worker is still starting/applying. Used by the shutdown checks in
    // README.md; harmless when absent.
    int rescanAfterMs = -1;
    const int rescanIndex = arguments.indexOf(QStringLiteral("--rescan-after"));
    if (rescanIndex >= 0 && rescanIndex + 1 < arguments.size())
        rescanAfterMs = arguments.at(rescanIndex + 1).toInt();
    int quitAfterMs = -1;
    const int quitIndex = arguments.indexOf(QStringLiteral("--quit-after"));
    if (quitIndex >= 0 && quitIndex + 1 < arguments.size())
        quitAfterMs = arguments.at(quitIndex + 1).toInt();

    // Evidence runs keep the engine's rotating file log inside the verify
    // folder, so the diagnostics bundle carries a real engine tail and nothing
    // is written to the operator's %LOCALAPPDATA%\Ferrous\logs.
    if (restoreMode || benchMode) {
        const QString logDir = QDir(verifyDir).filePath(QStringLiteral("logs"));
        qputenv("FERROUS_LOG_DIR", QDir::toNativeSeparators(logDir).toUtf8());
    }

    // The shell's profile store is separate from the classic egui store and
    // from FERROUS_CONFIG_DIR (presets). Evidence runs get <verifyDir>/profile
    // so they never read or write %APPDATA%\Ferrous; ProfileStore reads this
    // before EngineBridge is constructed.
    if (restoreMode || benchMode) {
        const QString profileDir = QDir(verifyDir).filePath(QStringLiteral("profile"));
        qputenv("FERROUS_QT_PROFILE_DIR", QDir::toNativeSeparators(profileDir).toUtf8());
        qInfo().noquote() << "profile store:" << QDir::toNativeSeparators(profileDir);
    }

    // Probe/start before the QML engine loads so the first binding already has
    // the status. A missing DLL or a failed engine start is non-fatal.
    EngineBridge bridge;
    qInfo().noquote() << "engine status:" << bridge.status();
    qInfo().noquote() << "engine path:" << bridge.libraryPath();
    qInfo().noquote() << "engine log:" << (bridge.logPath().isEmpty()
                                               ? QStringLiteral("-")
                                               : QDir::toNativeSeparators(bridge.logPath()));
    qInfo().noquote() << "engine renderer:" << bridge.renderer()
                      << "| scenes:" << bridge.sceneCount()
                      << "| last error:" << bridge.lastError();

    // Controls (outputs) and Mixer (audio) bridges. Declared before the QML
    // engine so they outlive QML teardown; both wrap the same engine handle.
    ControlsBridge controls(&bridge);
    MixerBridge mixer(&bridge);
    StatsBridge stats(&bridge);
    // System tray + clipboard image helper. Both are declared before the QML
    // engine so they outlive QML teardown. The tray menu calls the same
    // ControlsBridge methods the Session panel and toolbar call; the clipboard
    // helper only writes a PNG, Main.qml adds it through SourcesPanel.
    const QString trayStore =
        (restoreMode || benchMode)
            ? QDir(verifyDir).filePath(QStringLiteral("tray-settings.ini"))
            : QString();
    TrayController tray(&controls, trayStore);
    ClipboardBridge clipboard;
    HotkeysBridge hotkeys(&bridge, &controls);
    hotkeys.setVerifyMode(verifyMode);
    if (restoreMode || benchMode) {
        // Evidence runs keep the hidden-readout list beside the layout fixture,
        // never in the operator's registry.
        stats.setStoragePath(QDir(verifyDir).filePath(QStringLiteral("stats-settings.ini")));
        // The master loudness target is a UI preference; keep a verify run from changing the
        // operator's choice.
        mixer.setStoragePath(QDir(verifyDir).filePath(QStringLiteral("mixer-settings.ini")));
    }
    qInfo().noquote() << "controls bridge:"
                      << (controls.available() ? "available" : "unavailable")
                      << "| poll:" << controls.pollHz() << "Hz";
    qInfo().noquote() << "mixer bridge:" << (mixer.available() ? "available" : "unavailable")
                      << "| meters:" << mixer.meterHz() << "Hz";
    qInfo().noquote() << "stats bridge:" << (stats.available() ? "available" : "unavailable")
                      << "| poll:" << stats.pollMs() << "ms"
                      << "| ring:" << stats.capacity()
                      << "| settings:" << stats.settingsPath();
    qInfo().noquote() << "hotkeys:" << (hotkeys.available() ? "available" : "unavailable")
                      << "| path:" << hotkeys.libraryPath()
                      << "| ABI:" << hotkeys.abiVersion()
                      << "| default:" << hotkeys.defaultChord();
    if (!hotkeys.available())
        qInfo().noquote() << "hotkeys detail:"
                          << hotkeys.detail().split(QLatin1Char('\n')).constFirst();

    if (rescanAfterMs >= 0) {
        QTimer::singleShot(rescanAfterMs, &bridge, [&bridge, rescanAfterMs]() {
            qInfo().noquote() << "[test] re-scan after" << rescanAfterMs
                              << "ms (async work may be in flight)";
            bridge.probe();
        });
    }
    if (quitAfterMs >= 0) {
        QTimer::singleShot(quitAfterMs, &app, [quitAfterMs]() {
            qInfo().noquote() << "[test] quitting after" << quitAfterMs << "ms";
            QCoreApplication::quit();
        });
    }

    PreviewController preview;
    preview.setShotsDir(verifyDir);
    // The shared-texture QSG path is the production default. The native child
    // HWND remains available as a diagnostic fallback and starts hidden.
    preview.setEnabled(false);

    SharedPreviewController sharedPreview(&bridge);

    // The Vertical dock draws the engine's "vertical" shared-preview target: the
    // same BGRA8 ring + shared fence protocol as the Preview pane, so the live
    // vertical frame is imported as a texture (no CPU read-back, no second render
    // of the scene). It is enabled only while the dock is on screen (Main.qml's
    // paneVisible binding) and falls back to the schematic when the engine cannot
    // publish the target.
    VerticalPreviewController verticalPreview(&bridge);

    // Studio mode (docs/PLAN-STUDIO-RENDER.md): the engine owns the preview/program pair and
    // already publishes the preview scene on the "preview" shared-ring target. StudioBridge reads
    // ferrous_studio_state_json at 2 Hz (never per frame), writes the mode/preview/take calls, and
    // requests the "preview" ring only while the Preview dock shows the studio pane (Main.qml's
    // `paneVisible` binding, which follows studioBridge.enabled and the dock's visibility).
    StudioBridge studio(&bridge);
    qInfo().noquote() << "studio bridge:" << (studio.ffiAvailable() ? "available" : "unavailable")
                      << "| preview target:"
                      << (studio.targetResolved() ? "supported" : "missing");

    // Persistence goes to the real profile location in normal runs, and into
    // the screenshot directory for --verify / --verify-restore so evidence runs
    // never touch a user profile. --layout-file overrides both.
    QString layoutFile;
    const int layoutFileIndex = arguments.indexOf(QStringLiteral("--layout-file"));
    if (layoutFileIndex >= 0 && layoutFileIndex + 1 < arguments.size()) {
        layoutFile = arguments.at(layoutFileIndex + 1);
    } else if (restoreMode || benchMode) {
        layoutFile = QDir(verifyDir).filePath(QStringLiteral("ferrous-dock-layout.json"));
    } else {
        // A run with its own config dir (the soak, a packaged smoke, any isolated test) must not share
        // the user's layout: a run that ends with the docks closed would otherwise persist an empty
        // workspace and the next launch would open with nothing in it.
        const QByteArray configDir = qgetenv("FERROUS_CONFIG_DIR");
        const QString dataDir = configDir.isEmpty()
                ? QStandardPaths::writableLocation(QStandardPaths::AppDataLocation)
                : QString::fromLocal8Bit(configDir);
        layoutFile = QDir(dataDir).filePath(QStringLiteral("dock-layout.json"));
    }
    QDir().mkpath(QFileInfo(layoutFile).absolutePath());

    // Evidence flag: close one panel after the startup layout is applied. Used to measure the engine
    // with a preview that is not on screen (GPU budget: an unshown preview must not compose).
    QString hidePanelName;
    int hidePanelDelayMs = 0;
    const int hidePanelIndex = arguments.indexOf(QStringLiteral("--hide-panel"));
    if (hidePanelIndex >= 0 && hidePanelIndex + 1 < arguments.size())
        hidePanelName = arguments.at(hidePanelIndex + 1);
    const int hideAfterIndex = arguments.indexOf(QStringLiteral("--hide-panel-after"));
    if (hideAfterIndex >= 0 && hideAfterIndex + 1 < arguments.size())
        hidePanelDelayMs = arguments.at(hideAfterIndex + 1).toInt();
    // The symmetric evidence flag: open one panel after the layout is applied (the vertical dock
    // starts closed), so a measurement can compare a visible panel with the same panel hidden.
    QString showPanelName;
    const int showPanelIndex = arguments.indexOf(QStringLiteral("--show-panel"));
    if (showPanelIndex >= 0 && showPanelIndex + 1 < arguments.size())
        showPanelName = arguments.at(showPanelIndex + 1);
    // Evidence flag: capture the real window (the operator's profile/layout, not the verify
    // fixtures) once the layout settles. `--screenshot-after <ms>` changes the delay.
    QString screenshotPath;
    const int screenshotIndex = arguments.indexOf(QStringLiteral("--screenshot"));
    if (screenshotIndex >= 0 && screenshotIndex + 1 < arguments.size())
        screenshotPath = arguments.at(screenshotIndex + 1);
    int screenshotDelayMs = 4000;
    const int screenshotAfterIndex = arguments.indexOf(QStringLiteral("--screenshot-after"));
    if (screenshotAfterIndex >= 0 && screenshotAfterIndex + 1 < arguments.size())
        screenshotDelayMs = arguments.at(screenshotAfterIndex + 1).toInt();
    // Parity evidence: start in one theme and/or at the mockup's client size. These only
    // change this run; they never write the operator's appearance or layout.
    //   --theme graphite|glass|broadcast
    //   --window-size 1440x725          (client pixels, before the native frame)
    QString startupTheme;
    const int themeIndex = arguments.indexOf(QStringLiteral("--theme"));
    if (themeIndex >= 0 && themeIndex + 1 < arguments.size())
        startupTheme = arguments.at(themeIndex + 1).trimmed().toLower();
    const bool startupStudioMode = arguments.contains(QStringLiteral("--studio-mode"));
    int startupWindowWidth = 0;
    int startupWindowHeight = 0;
    const int windowSizeIndex = arguments.indexOf(QStringLiteral("--window-size"));
    if (windowSizeIndex >= 0 && windowSizeIndex + 1 < arguments.size()) {
        const QStringList parts = arguments.at(windowSizeIndex + 1).split(QLatin1Char('x'));
        if (parts.size() == 2) {
            startupWindowWidth = parts.at(0).toInt();
            startupWindowHeight = parts.at(1).toInt();
        }
    }
    // Evidence flag: float one panel at a known size, so a layout can be inspected at the width the
    // mockup uses instead of only in its 340 px dock. `--float-panel-size 640x800`.
    QString floatPanelName;
    const int floatPanelIndex = arguments.indexOf(QStringLiteral("--float-panel"));
    if (floatPanelIndex >= 0 && floatPanelIndex + 1 < arguments.size())
        floatPanelName = arguments.at(floatPanelIndex + 1);
    int floatPanelW = 640;
    int floatPanelH = 800;
    const int floatSizeIndex = arguments.indexOf(QStringLiteral("--float-panel-size"));
    if (floatSizeIndex >= 0 && floatSizeIndex + 1 < arguments.size()) {
        const QStringList parts = arguments.at(floatSizeIndex + 1).split(QLatin1Char('x'));
        if (parts.size() == 2) {
            floatPanelW = parts.at(0).toInt();
            floatPanelH = parts.at(1).toInt();
        }
    }

    // Evidence/test override for the TikTok settings document. Given, the
    // bridge also uses an in-memory token store, so a packaged smoke test never
    // reads the user profile or the keyring.
    QString tiktokSettingsArg;
    const int tiktokSettingsIndex = arguments.indexOf(QStringLiteral("--tiktok-settings"));
    if (tiktokSettingsIndex >= 0 && tiktokSettingsIndex + 1 < arguments.size())
        tiktokSettingsArg = arguments.at(tiktokSettingsIndex + 1);

    // Declared before the QML engine so it outlives QML teardown; the gateway
    // pointer is attached after the engine exists.
    DockLayoutController dockLayout;

    // Accessibility evidence: Tab-order / accessible-name walk and real key
    // delivery. Registered as `a11yProbe`; unused unless QML --verify calls it.
    A11yProbe probe;

    // The Custom/Browser dock is lazy: attach() only records the placeholder;
    // WebView2 is created the first time the dock becomes visible. Evidence
    // runs use a profile inside the verify directory, never the user profile.
    WebViewHost browser;
    const QString browserProfile =
        (restoreMode || benchMode)
            ? QDir(verifyDir).filePath(QStringLiteral("webview2-profile"))
            : QDir(QStandardPaths::writableLocation(QStandardPaths::AppDataLocation))
                  .filePath(QStringLiteral("webview2-profile"));
    browser.setUserDataDir(browserProfile);
    browser.setShotsDir(verifyDir);
    qInfo().noquote() << "browser: WebView2 profile" << QDir::toNativeSeparators(browserProfile)
                      << "| COM STA" << (comReady ? "ready" : "already initialised");

    // Soundboard: the pad model persists to a temp JSON document (beside the layout fixture in
    // evidence runs) and now plays through the engine's own soundboard. The store resolves the
    // additive ferrous_soundboard_* exports from the loaded DLL itself, so a DLL that predates
    // them keeps the dock alive with a named reason instead of audio.
    SoundboardStore soundboard(&bridge);
    const QString soundboardFile =
        (restoreMode || benchMode)
            ? QDir(verifyDir).filePath(QStringLiteral("soundboard-pads.json"))
            : QDir(QStandardPaths::writableLocation(QStandardPaths::TempLocation))
                  .filePath(QStringLiteral("ferrous-qt-soundboard.json"));
    soundboard.setStoragePath(soundboardFile);

    // TikTok LIVE service (ferrous_tiktok_ffi.dll). The bridge owns the handle,
    // the 30 Hz event poll and the chat model; the dock is closed by default.
    // Evidence runs keep tiktok.json beside the layout fixture and use an
    // in-memory token store, so they never read or write the user's keyring.
    TikTokBridge tiktok;
    const bool tiktokTestSettings = !tiktokSettingsArg.isEmpty();
    const QString tiktokSettings =
        tiktokTestSettings
            ? QDir::cleanPath(QFileInfo(tiktokSettingsArg).absoluteFilePath())
            : (restoreMode || benchMode)
                  ? QDir(verifyDir).filePath(QStringLiteral("tiktok.json"))
                  : QDir(QStandardPaths::writableLocation(QStandardPaths::AppDataLocation))
                        .filePath(QStringLiteral("tiktok.json"));
    tiktok.setEphemeralStore(restoreMode || benchMode || tiktokTestSettings);
    tiktok.setVerifyMode(verifyMode);
    tiktok.setSettingsPath(tiktokSettings);
    // The dock is closed by default and the service builds an FFI handle + a Tokio runtime with two
    // workers, so a normal launch starts it on first use (Main.qml calls ensureStarted() when the
    // dock becomes visible). Evidence runs keep the old eager start so their fixtures are stable.
    if (verifyMode || restoreMode || benchMode)
        tiktok.start();

    // go_live -> take_start_result -> the engine's stream output. The bridge
    // wipes the key; EngineBridge only builds the session JSON and logs that
    // credentials were queued. Without both ferrous_stream_start/stop in the
    // loaded DLL the hooks stay unset, so the dock reports "output FFI not
    // wired" and discards the credentials instead of leaking them.
    TikTokBridge::OutputHooks tiktokOutput;
    if (bridge.streamOutputAvailable()) {
        tiktokOutput.start = [&bridge](const QString &server, const QByteArray &key,
                                       QString *error) {
            return bridge.startStreamWithCredentials(server, key, error);
        };
        tiktokOutput.stop = [&bridge]() { bridge.stopStream(); };
    }
    tiktok.setOutputHooks(tiktokOutput);
    QObject::connect(&bridge, &EngineBridge::streamOutputStopped, &tiktok,
                     &TikTokBridge::streamOutputStopped);

    qInfo().noquote() << "tiktok status:" << (tiktok.available() ? "available" : "unavailable")
                      << "| path:" << tiktok.libraryPath()
                      << "| ABI:" << tiktok.abiVersion()
                      << "| settings:" << QDir::toNativeSeparators(tiktokSettings)
                      << "| detail:" << tiktok.detail().split(QLatin1Char('\n')).constFirst();
    qInfo().noquote() << "tiktok output:" << tiktok.outputStatus()
                      << "| engine stream FFI:" << (bridge.streamOutputAvailable()
                                                        ? "available"
                                                        : "missing");

    // VST3 plugin host (ferrous_vst3_ffi.dll). The bridge owns the loaded plugin
    // and the native editor host; scan runs on the thread pool. Evidence runs
    // persist the last state document beside the layout fixture, never in the
    // user profile.
    Vst3Bridge vst3;
    const QString vst3State =
        (restoreMode || benchMode)
            ? QDir(verifyDir).filePath(QStringLiteral("vst3-state.json"))
            : QDir(QStandardPaths::writableLocation(QStandardPaths::AppDataLocation))
                  .filePath(QStringLiteral("vst3-state.json"));
    vst3.setStatePath(vst3State);
    vst3.setShotsDir(verifyDir);
    qInfo().noquote() << "vst3 status:" << (vst3.available() ? "available" : "unavailable")
                      << "| path:" << vst3.libraryPath() << "| ABI:" << vst3.abiVersion()
                      << "| state:" << QDir::toNativeSeparators(vst3State);
    if (!vst3.available())
        qInfo().noquote() << "vst3 detail:" << vst3.detail().split(QLatin1Char('\n')).constFirst();

    // Setup & Benchmark: the auto-tune sweep ABI (ferrous_autotune_ffi.dll). The
    // bridge polls its bounded event queue at 30 Hz only while a run is active
    // and owns the handle; the dialog is a QML popup, not a KDDW dock. Evidence
    // runs enable the verify-only injection helpers (never a real sweep).
    AutotuneBridge autotune(&bridge);
    autotune.setVerifyMode(verifyMode);
    qInfo().noquote() << "autotune status:"
                      << (autotune.available() ? "available" : "unavailable")
                      << "| path:" << autotune.libraryPath()
                      << "| ABI:" << autotune.abiVersion()
                      << "| version:" << autotune.versionString()
                      << "| poll:" << autotune.pollHz() << "Hz";
    if (!autotune.available())
        qInfo().noquote()
            << "autotune detail:"
            << autotune.detail().split(QLatin1Char('\n')).constFirst();

    // Configuration service: the schema, validation and preset store behind the
    // Settings window. Evidence runs keep the preset file inside the verify
    // directory, never in the user's %APPDATA% profile. Set before the bridge
    // constructor, which loads the preset list.
    if (restoreMode || benchMode) {
        const QString configDir = QDir(verifyDir).filePath(QStringLiteral("config"));
        qputenv("FERROUS_CONFIG_DIR", QDir::toNativeSeparators(configDir).toUtf8());
        qInfo().noquote() << "config dir:" << QDir::toNativeSeparators(configDir);
    }
    ConfigBridge config(&bridge);
    config.setVerifyMode(verifyMode);
    qInfo().noquote() << "config status:" << (config.available() ? "available" : "unavailable")
                      << "| path:" << config.libraryPath() << "| ABI:" << config.abiVersion()
                      << "| schema:" << config.schemaId() << "| tabs:" << config.tabCount()
                      << "| fields:" << config.fieldCount();
    if (!config.available())
        qInfo().noquote() << "config detail:"
                          << config.detail().split(QLatin1Char('\n')).constFirst();

    // Remote control (obs-websocket v5). Both DLLs are loaded at startup (the
    // packaged launch check expects them). The server follows the settings
    // document's remote.* values and stays off until they say enabled. The
    // password is never logged: only whether one is set.
    RemoteBridge remote(&bridge, &config);
    remote.setVerifyMode(verifyMode);
    qInfo().noquote() << "remote:" << (remote.available() ? "available" : "unavailable")
                      << "| path:" << remote.libraryPath()
                      << "| dispatch:" << remote.dispatchLibraryPath()
                      << "| ABI:" << remote.abiVersion()
                      << "| state:" << remote.state()
                      << "| port:" << remote.port()
                      << "| password:" << (remote.hasPassword() ? "set" : "empty")
                      << "| network:" << remote.allowNetwork();
    if (!remote.available())
        qInfo().noquote() << "remote detail:"
                          << remote.detail().split(QLatin1Char('\n')).constFirst();

    // OBS import, Pre-flight and Diagnostics. All three load their DLL at
    // startup (so the packaged-process check sees them) and keep the dialog
    // state in memory. Evidence runs never write into the operator profile:
    // the fixtures and the diagnostics output live in the verify directory.
    ObsImportBridge obsImport(&bridge);
    obsImport.setVerifyMode(verifyMode);
    qInfo().noquote() << "obs import:" << (obsImport.available() ? "available" : "unavailable")
                      << "| path:" << obsImport.libraryPath()
                      << "| ABI:" << obsImport.abiVersion()
                      << "| version:" << obsImport.versionString();
    if (!obsImport.available())
        qInfo().noquote() << "obs import detail:"
                          << obsImport.detail().split(QLatin1Char('\n')).constFirst();

    // First-run migration: discovery + consent over ferrous_migrate_ffi.dll.
    // The bridge only reads the classic profile; the answer (imported/skipped)
    // is recorded in the shell's QSettings. Evidence runs use a disposable INI
    // beside the layout fixture and never auto-open the dialog.
    MigrateBridge migrate(&bridge, &dockLayout);
    migrate.setVerifyMode(verifyMode);
    migrate.setAutoPromptAllowed(!restoreMode && !benchMode);
    if (restoreMode || benchMode)
        migrate.setStoragePath(QDir(verifyDir).filePath(QStringLiteral("migrate-settings.ini")));
    qInfo().noquote() << "migrate:" << (migrate.available() ? "available" : "unavailable")
                      << "| path:" << migrate.libraryPath()
                      << "| ABI:" << migrate.abiVersion()
                      << "| version:" << migrate.versionString()
                      << "| store:" << migrate.storagePath();
    if (!migrate.available())
        qInfo().noquote() << "migrate detail:"
                          << migrate.detail().split(QLatin1Char('\n')).constFirst();

    // GitHub release check (the egui port, app/src/update.rs:12). User-initiated
    // only: About -> "Check for updates" sends one request; there is no startup
    // check and no periodic timer. The only write is the last-checked time in QSettings
    // (an INI beside the layout fixture in evidence runs). It never downloads
    // or installs anything - "Open release page" hands the URL to the browser.
    UpdateBridge updates;
    updates.setVerifyMode(verifyMode);
    if (restoreMode || benchMode)
        updates.setStoragePath(QDir(verifyDir).filePath(QStringLiteral("update-settings.ini")));
    qInfo().noquote() << "update check:" << updates.endpoint()
                      << "| current:" << updates.currentVersion()
                      << "| last checked:"
                      << (updates.lastChecked().isEmpty() ? QStringLiteral("never")
                                                          : updates.lastChecked());

    PreflightBridge preflight(&bridge, &config);
    qInfo().noquote() << "preflight:" << (preflight.available() ? "available" : "unavailable")
                      << "| path:" << preflight.libraryPath()
                      << "| ABI:" << preflight.abiVersion()
                      << "| version:" << preflight.versionString()
                      << "| poll:" << preflight.pollHz() << "Hz";
    if (!preflight.available())
        qInfo().noquote() << "preflight detail:"
                          << preflight.detail().split(QLatin1Char('\n')).constFirst();
    // The output Start gate reads the cached `ffmpeg` + `encoders` verdict from
    // the Pre-flight library. Attaching requests the one startup check (after
    // the engine is ready, on the library's worker) and every later re-check.
    controls.setPreflight(&preflight);
    // First-run default: adopt NVENC once both the engine and the encoder probe are ready. The
    // engine method is idempotent and refuses a saved/migrated profile or a non-stock encoder.
    // Evidence runs keep their own encoder: a --settings seed or a verify/bench profile is a
    // deliberate choice, not a stock default.
    const bool autoEncoderRun = !verifyMode && !benchMode && !verifyRestoreMode
                                && arguments.indexOf(QStringLiteral("--settings")) < 0;
    const auto maybeAutoEncoder = [&bridge, &preflight]() {
        if (!preflight.mediaChecked() || preflight.encoderChoices().isEmpty())
            return;
        QStringList names;
        const QVariantList choices = preflight.encoderChoices();
        for (const QVariant &choice : choices)
            names.append(choice.toMap().value(QStringLiteral("value")).toString());
        bridge.autoSelectEncoderForFreshProfile(names);
    };
    if (autoEncoderRun) {
        QObject::connect(&preflight, &PreflightBridge::mediaChanged, &bridge, maybeAutoEncoder);
        QObject::connect(&bridge, &EngineBridge::statusChanged, &bridge, maybeAutoEncoder);
    }
    qInfo().noquote() << "media gate: attached |" << controls.mediaReport();

    DiagnosticsBridge diagnostics(&bridge, &config);
    diagnostics.setVerifyMode(verifyMode);
    if (verifyMode || verifyRestoreMode || verifyBadMode)
        diagnostics.setOutputDir(QDir(verifyDir).filePath(QStringLiteral("diagnostics")));
    qInfo().noquote() << "diagnostics:"
                      << (diagnostics.available() ? "available" : "unavailable")
                      << "| path:" << diagnostics.libraryPath()
                      << "| ABI:" << diagnostics.abiVersion()
                      << "| version:" << diagnostics.versionString();
    if (!diagnostics.available())
        qInfo().noquote() << "diagnostics detail:"
                          << diagnostics.detail().split(QLatin1Char('\n')).constFirst();

    // Filters schema/chain/preset service. Declared before the QML engine (so it
    // outlives QML teardown) and after EngineBridge (so the engine handle is
    // still valid while the panel is destroyed). Evidence runs use the config
    // directory inside the verify folder, so filter-presets.json is never
    // written into the operator profile.
    FiltersBridge filters(&bridge);
    qInfo().noquote() << "filters:" << (filters.available() ? "available" : "unavailable")
                      << "| path:" << filters.libraryPath()
                      << "| ABI:" << filters.abiVersion()
                      << "| schema:" << filters.schemaId()
                      << "| video kinds:" << filters.videoKindCount()
                      << "| audio kinds:" << filters.audioKindCount();
    if (!filters.available())
        qInfo().noquote() << "filters detail:"
                          << filters.detail().split(QLatin1Char('\n')).constFirst();

    // Multiview/projector configuration + geometry (ferrous_multiview_ffi.dll).
    // Independent of the engine: the library is pure data/integer math. Declared
    // before the QML engine so it outlives QML teardown; its destructor drops
    // the QLibrary. The actual P1-6 renderer does not exist yet, so the panel
    // edits and previews configuration only.
    MultiviewBridge multiview;
    qInfo().noquote() << "multiview:" << (multiview.available() ? "available" : "unavailable")
                      << "| path:" << multiview.libraryPath()
                      << "| ABI:" << multiview.abiVersion()
                      << "| valid:" << multiview.valid()
                      << "| tiles:" << multiview.tileCount()
                      << "| projectors:" << multiview.projectorCount();
    if (!multiview.available())
        qInfo().noquote() << "multiview detail:"
                          << multiview.detail().split(QLatin1Char('\n')).constFirst();

    // Vertical canvas editor (ferrous_vertical_ffi.dll): presets, the scene's
    // plan and validation. The bridge loads the DLL at startup (the packaged
    // launch check expects it) and plans once the engine is ready. It writes
    // placements only through Apply, as one ferrous_engine_set_collection call.
    VerticalBridge vertical(&bridge);
    qInfo().noquote() << "vertical:" << (vertical.available() ? "available" : "unavailable")
                      << "| path:" << vertical.libraryPath()
                      << "| ABI:" << vertical.abiVersion()
                      << "| version:" << vertical.versionString()
                      << "| presets:" << vertical.canvasPresets().size()
                      << "| canvas:" << vertical.canvasWidth() << "x" << vertical.canvasHeight();
    if (!vertical.available())
        qInfo().noquote() << "vertical detail:"
                          << vertical.detail().split(QLatin1Char('\n')).constFirst();

    int exitCode = 0;

    // Everything the QML engine owns - the window, its D3D11 RHI, the imported texture nodes - is
    // destroyed at the end of this scope, *before* COM is uninitialised below. It used to be destroyed
    // after CoUninitialize(), leaving the RHI and every QSGTexture to release against a COM apartment
    // that no longer existed (~TextureNode has a documented "leak at process exit" branch for that).
    {
    QQmlApplicationEngine qml;

    // KDDockWidgets' shared QtQuick build ships the com/kdab/dockwidgets QML
    // module in the build tree, not its install prefix. Try the runtime
    // override first, then the module staged next to the exe by CMake, then the
    // documented build-tree path.
    QStringList kddwImportPaths;
    if (qEnvironmentVariableIsSet("KDDW_QML_IMPORT"))
        kddwImportPaths << qEnvironmentVariable("KDDW_QML_IMPORT");
    kddwImportPaths << QCoreApplication::applicationDirPath();
    kddwImportPaths << QString::fromLatin1(KDDW_QML_IMPORT_DIR);
    kddwImportPaths.removeDuplicates();
    for (const QString &path : kddwImportPaths)
        qml.addImportPath(path);
    // QtQuick.Dialogs (Settings Browse / preset import/export) lives in the Qt
    // installation's qml directory. A build-tree run resolves QmlImportsPath to
    // the build folder, which only has a partial copy, so add the compile-time
    // installation path first when it exists. Deployed packages get it from
    // windeployqt.
    const QString qtQmlPrefix = QString::fromLatin1(QT_QML_IMPORT_DIR);
    if (QFileInfo::exists(qtQmlPrefix + QStringLiteral("/QtQuick/Dialogs/qmldir")))
        qml.addImportPath(qtQmlPrefix);
    const QString qtQmlImports = QLibraryInfo::path(QLibraryInfo::QmlImportsPath);
    if (!qtQmlImports.isEmpty())
        qml.addImportPath(qtQmlImports);
    qInfo().noquote() << "KDDW import paths:" << kddwImportPaths.join(", ");
    qInfo().noquote() << "Qt QML import path:" << QDir::toNativeSeparators(qtQmlImports);
    qInfo().noquote() << "Qt QML prefix:" << QDir::toNativeSeparators(qtQmlPrefix)
                      << "| dialogs:"
                      << QFileInfo::exists(qtQmlPrefix
                                           + QStringLiteral("/QtQuick/Dialogs/qmldir"));

    KDDockWidgets::QtQuick::Platform::instance()->setQmlEngine(&qml);

    dockLayout.setEngine(&qml);
    dockLayout.setStoragePath(layoutFile);
    qInfo().noquote() << "dock layout:" << QDir::toNativeSeparators(layoutFile);

    // `--settings <file>`: the document is read here rather than in QML because Qt 6 blocks file://
    // XMLHttpRequest unless QML_XHR_ALLOW_FILE_READ is set, and a security switch is the wrong price
    // for a test and evidence flag. Main.qml merges it over the live settings and applies it.
    {
        const int seedIndex = arguments.indexOf(QStringLiteral("--settings"));
        if (seedIndex >= 0 && seedIndex + 1 < arguments.size()) {
            QFile seedFile(arguments.at(seedIndex + 1));
            if (seedFile.open(QIODevice::ReadOnly | QIODevice::Text)) {
                const QString seed = QString::fromUtf8(seedFile.readAll());
                qml.rootContext()->setContextProperty(QStringLiteral("settingsSeedJson"), seed);
                qInfo().noquote() << "[settings] seed document read from"
                                  << arguments.at(seedIndex + 1) << "(" << seed.size() << "bytes )";
            } else {
                qWarning().noquote() << "[settings] cannot read seed"
                                     << arguments.at(seedIndex + 1) << ":" << seedFile.errorString();
            }
        }
    }

    qml.rootContext()->setContextProperty(QStringLiteral("engineBridge"), &bridge);
    qml.rootContext()->setContextProperty(QStringLiteral("controlsBridge"), &controls);
    qml.rootContext()->setContextProperty(QStringLiteral("trayBridge"), &tray);
    qml.rootContext()->setContextProperty(QStringLiteral("clipboardBridge"), &clipboard);
    qml.rootContext()->setContextProperty(QStringLiteral("hotkeysBridge"), &hotkeys);
    qml.rootContext()->setContextProperty(QStringLiteral("mixerBridge"), &mixer);
    qml.rootContext()->setContextProperty(QStringLiteral("statsBridge"), &stats);
    qml.rootContext()->setContextProperty(QStringLiteral("previewBridge"), &preview);
    qml.rootContext()->setContextProperty(QStringLiteral("sharedPreview"), &sharedPreview);
    qml.rootContext()->setContextProperty(QStringLiteral("verticalPreview"), &verticalPreview);
    qml.rootContext()->setContextProperty(QStringLiteral("studioBridge"), &studio);
    qml.rootContext()->setContextProperty(QStringLiteral("dockLayout"), &dockLayout);
    qml.rootContext()->setContextProperty(QStringLiteral("a11yProbe"), &probe);
    qml.rootContext()->setContextProperty(QStringLiteral("textScaleBridge"), &textScale);
    qml.rootContext()->setContextProperty(QStringLiteral("browserBridge"), &browser);
    qml.rootContext()->setContextProperty(QStringLiteral("soundboardStore"), &soundboard);
    qml.rootContext()->setContextProperty(QStringLiteral("tiktokBridge"), &tiktok);
    qml.rootContext()->setContextProperty(QStringLiteral("tiktokChat"), tiktok.chatModel());
    qml.rootContext()->setContextProperty(QStringLiteral("vst3Bridge"), &vst3);
    qml.rootContext()->setContextProperty(QStringLiteral("autotuneBridge"), &autotune);
    qml.rootContext()->setContextProperty(QStringLiteral("configBridge"), &config);
    qml.rootContext()->setContextProperty(QStringLiteral("remoteBridge"), &remote);
    qml.rootContext()->setContextProperty(QStringLiteral("obsImportBridge"), &obsImport);
    qml.rootContext()->setContextProperty(QStringLiteral("preflightBridge"), &preflight);
    qml.rootContext()->setContextProperty(QStringLiteral("diagnosticsBridge"), &diagnostics);
    qml.rootContext()->setContextProperty(QStringLiteral("migrateBridge"), &migrate);
    qml.rootContext()->setContextProperty(QStringLiteral("updateBridge"), &updates);
    qml.rootContext()->setContextProperty(QStringLiteral("filtersBridge"), &filters);
    qml.rootContext()->setContextProperty(QStringLiteral("multiviewBridge"), &multiview);
    qml.rootContext()->setContextProperty(QStringLiteral("verticalBridge"), &vertical);
    qml.rootContext()->setContextProperty(QStringLiteral("startupTheme"), startupTheme);
    qml.rootContext()->setContextProperty(QStringLiteral("startupStudioMode"), startupStudioMode);
    qml.rootContext()->setContextProperty(QStringLiteral("startupWindowWidth"), startupWindowWidth);
    qml.rootContext()->setContextProperty(QStringLiteral("startupWindowHeight"), startupWindowHeight);
    qml.rootContext()->setContextProperty(QStringLiteral("verifyMode"), verifyMode);
    qml.rootContext()->setContextProperty(QStringLiteral("verifyRestoreMode"),
                                          verifyRestoreMode);
    qml.rootContext()->setContextProperty(QStringLiteral("verifyBadMode"), verifyBadMode);
    qml.rootContext()->setContextProperty(QStringLiteral("benchMode"), benchMode);
    qml.rootContext()->setContextProperty(QStringLiteral("verifyDir"), verifyDir);
    qml.rootContext()->setContextProperty(QStringLiteral("hidePanelName"), hidePanelName);
    qml.rootContext()->setContextProperty(QStringLiteral("hidePanelDelayMs"), hidePanelDelayMs);
    qml.rootContext()->setContextProperty(QStringLiteral("showPanelName"), showPanelName);
    qml.rootContext()->setContextProperty(QStringLiteral("screenshotPath"), screenshotPath);
    qml.rootContext()->setContextProperty(QStringLiteral("screenshotDelayMs"), screenshotDelayMs);
    // Evidence flag: open a source dialog before the screenshot, since --verify captures the
    // dock hosts and not the dialogs that replaced them. `--open-dialog properties|filters`.
    QString openDialogName;
    const int openDialogIndex = arguments.indexOf(QStringLiteral("--open-dialog"));
    if (openDialogIndex >= 0 && openDialogIndex + 1 < arguments.size())
        openDialogName = arguments.at(openDialogIndex + 1);
    qml.rootContext()->setContextProperty(QStringLiteral("openDialogName"), openDialogName);
    qml.rootContext()->setContextProperty(QStringLiteral("floatPanelName"), floatPanelName);
    qml.rootContext()->setContextProperty(QStringLiteral("floatPanelW"), floatPanelW);
    qml.rootContext()->setContextProperty(QStringLiteral("floatPanelH"), floatPanelH);
    // Accessibility pass: Windows' animation switch, read once and consumed by
    // Theme.reduceMotion (a 0 ms transition still applies its final value).
    const bool animationsEnabled = osAnimationsEnabled();
    qml.rootContext()->setContextProperty(QStringLiteral("systemReduceMotion"),
                                          !animationsEnabled);
    qInfo().noquote() << "os animations:" << (animationsEnabled ? "on" : "off")
                      << "| reduce motion:" << (!animationsEnabled ? "on" : "off");

    qml.loadFromModule(QStringLiteral("FerrousShell"), QStringLiteral("Main"));

    logCommit("startup");
    if (qml.rootObjects().isEmpty()) {
        qCritical() << "failed to load FerrousShell/Main";
        return 1;
    }

    if (auto *window = qobject_cast<QQuickWindow *>(qml.rootObjects().constFirst())) {
        // Keyboard / screen-reader evidence: the probe walks the real Tab chain
        // and sends real key events (docs/VALIDATION.md checklist).
        probe.setWindow(window);
        // Fit the default window to the screen's available logical area. A
        // 1366x768 panel at 125 % is 1092x614 logical px; the old fixed
        // 1440x860 window put the status bar and the bottom splitter off-screen.
        QSize startupSize(1440, 860);
        // --window-size is the parity/evidence override; otherwise fit the default
        // to the screen's available logical area (1366x768 at 125 % is 1092x614).
        if (startupWindowWidth > 0 && startupWindowHeight > 0) {
            startupSize = QSize(startupWindowWidth, startupWindowHeight);
        } else if (const QScreen *screen = window->screen()) {
            const QRect available = screen->availableGeometry();
            startupSize.setWidth(qMin(startupSize.width(), qMax(720, available.width() - 80)));
            startupSize.setHeight(qMin(startupSize.height(), qMax(480, available.height() - 80)));
        }
        window->resize(startupSize);
        // Dark caption before first paint: winId() forces the native window
        // into existence now, so the attribute lands before the light caption
        // is ever shown.
        applyDarkCaption(reinterpret_cast<HWND>(window->winId()));
        // The tray's Show/Hide action and tooltip need the real window. It is a
        // QPointer on the controller, so QML teardown cannot leave it dangling.
        tray.setWindow(window);
        // RegisterHotKey targets the main window; WM_HOTKEY is then delivered
        // to it and consumed by HotkeysBridge's native event filter.
        hotkeys.setWindow(window);
        if (restoreMode) {
            // Deterministic position for PrintWindow evidence.
            window->setPosition(40, 40);
            window->requestActivate();
        }

        // --------------------------------------------------------- startup timing
        // The engine starts asynchronously, so the window is shown long before
        // ENGINE_STARTED. Measure both from "window shown" and log them in the
        // bridge (first frame is logged here, the start event in EngineBridge).
        bridge.noteWindowShown();
        qInfo().noquote() << "[startup] window shown; waiting for first frame and"
                             " FERROUS_EV_ENGINE_STARTED";

        QElapsedTimer windowClock;
        windowClock.start();
        QObject::connect(window, &QQuickWindow::frameSwapped, window,
                         [&bridge, windowClock, firstFrame = false]() mutable {
                             if (firstFrame)
                                 return;
                             firstFrame = true;
                             const qint64 elapsed = windowClock.elapsed();
                             bridge.noteFirstFrame(elapsed);
                         });
    }

    if (verifyMode)
        qInfo().noquote() << "verify mode: screenshots ->" << QDir::toNativeSeparators(verifyDir);
    if (verifyRestoreMode)
        qInfo().noquote() << "verify-restore mode: layout ->" << QDir::toNativeSeparators(layoutFile);
    if (persistSeedMode || persistCheckMode || persistCrashMode)
        qInfo().noquote() << "[persist] mode:"
                          << (persistSeedMode ? "seed"
                                              : persistCheckMode ? "check" : "crash")
                          << "| store:"
                          << QDir::toNativeSeparators(bridge.profileStore()->root())
                          << "| expected fps:" << persistFps;

    // Reproducible profile-store evidence:
    //   --verify-persist            create scenes/sources + change video.fps, exit normally
    //   --verify-persist-check      restart, assert the same state, screenshot, exit 0/1
    //   --verify-persist-crash      change video.fps and wait to be killed (atomic-write test)
    if (persistSeedMode || persistCheckMode || persistCrashMode) {
        auto *readyWatch = new QTimer(&app);
        readyWatch->setInterval(100);
        auto *waitClock = new QElapsedTimer;
        waitClock->start();
        QObject::connect(
            readyWatch, &QTimer::timeout, &app,
            [&, readyWatch, waitClock]() {
                if (!bridge.ready()) {
                    if (waitClock->elapsed() > 20000) {
                        readyWatch->stop();
                        qCritical() << "[persist] the engine never became ready; aborting";
                        QCoreApplication::exit(1);
                    }
                    return;
                }
                readyWatch->stop();
                delete waitClock;

                if (persistCrashMode) {
                    const bool set = config.setValue(QStringLiteral("video.fps"), persistFps);
                    const bool applied = config.apply();
                    qInfo().noquote()
                        << "[persist] crash probe armed | video.fps:" << persistFps
                        << "| set:" << set << "| apply:" << applied
                        << "| kill the process now (Stop-Process -Force)";
                    return;
                }

                if (persistSeedMode) {
                    const bool renamed = bridge.renameScene(0, QStringLiteral("Persist Scene"));
                    const bool source =
                        bridge.addSource(QStringLiteral("test_pattern"),
                                         QStringLiteral("Persist Source"));
                    const bool scene = bridge.addScene(QStringLiteral("Persist Scene 2"));
                    const bool set = config.setValue(QStringLiteral("video.fps"), persistFps);
                    const bool applied = config.apply();
                    qInfo().noquote()
                        << "[persist] seed mutations | rename:" << renamed
                        << "| source:" << source << "| scene:" << scene
                        << "| set fps:" << set << "| apply:" << applied
                        << "| state:" << config.applyState();
                    // Settings debounce 1 s + collection debounce 2 s + margin.
                    QTimer::singleShot(4000, &app, [&]() {
                        const bool shot = preview.capture(QStringLiteral("30-persist-seed"));
                        qInfo().noquote()
                            << "[persist] seed done | scenes:" << bridge.scenes().size()
                            << "| sources:" << bridge.sources().size()
                            << "| video.fps:" << config.value(QStringLiteral("video.fps")).toInt()
                            << "| screenshot:" << shot
                            << "| settings:"
                            << QDir::toNativeSeparators(
                                   bridge.profileStore()->settingsPath())
                            << "| collection:"
                            << QDir::toNativeSeparators(
                                   bridge.profileStore()->collectionPath());
                        QCoreApplication::exit(0);
                    });
                    return;
                }

                // Check mode: the startup apply (collection first, then the
                // async settings apply) has completed by now.
                QTimer::singleShot(3500, &app, [&]() {
                    const QJsonObject collection =
                        QJsonDocument::fromJson(bridge.collectionJson().toUtf8()).object();
                    const QJsonObject settings =
                        QJsonDocument::fromJson(bridge.settingsJson().toUtf8()).object();
                    const int fps = settings.value(QStringLiteral("video"))
                                        .toObject()
                                        .value(QStringLiteral("fps"))
                                        .toInt();
                    QStringList sceneNames;
                    bool sourceOk = false;
                    for (const QJsonValue &value :
                         collection.value(QStringLiteral("scenes")).toArray()) {
                        const QJsonObject scene = value.toObject();
                        sceneNames.append(scene.value(QStringLiteral("name")).toString());
                        for (const QJsonValue &item :
                             scene.value(QStringLiteral("items")).toArray()) {
                            if (item.toObject().value(QStringLiteral("name")).toString()
                                == QLatin1String("Persist Source")) {
                                sourceOk = true;
                            }
                        }
                    }
                    const bool scenesOk = sceneNames.contains(QStringLiteral("Persist Scene"))
                                          && sceneNames.contains(QStringLiteral("Persist Scene 2"));
                    const bool fpsOk = fps == persistFps;
                    const bool ok = scenesOk && sourceOk && fpsOk;
                    const bool shot = preview.capture(QStringLiteral("31-persist-restored"));
                    qInfo().noquote()
                        << "[persist] check" << (ok ? "PASS" : "FAIL")
                        << "| scenes:" << sceneNames.join(QLatin1Char(','))
                        << "| source present:" << sourceOk
                        << "| video.fps:" << fps << "(expected" << persistFps << ")"
                        << "| ui value:" << config.value(QStringLiteral("video.fps")).toInt()
                        << "| active profile:"
                        << bridge.profileStore()->activeProfileName()
                        << "| collection:"
                        << bridge.profileStore()->activeCollectionName()
                        << "| origin:" << bridge.profileStore()->origin()
                        << "| screenshot:" << shot;
                    QCoreApplication::exit(ok ? 0 : 1);
                });
            });
        readyWatch->start();
    }

    // First-run migration: import through the wizard's own path (fresh
    // discovery + consent defaults), then prove the Qt store was seeded once
    // and a relaunch does not import again.
    if (persistMigrateMode || persistMigrateCheckMode) {
        qInfo().noquote() << "[persist] migration mode:"
                          << (persistMigrateMode ? "import" : "relaunch")
                          << "| store:"
                          << QDir::toNativeSeparators(bridge.profileStore()->root())
                          << "| done store:" << QDir::toNativeSeparators(migrate.storagePath());

        auto *readyWatch = new QTimer(&app);
        readyWatch->setInterval(100);
        auto *waitClock = new QElapsedTimer;
        waitClock->start();
        QObject::connect(
            readyWatch, &QTimer::timeout, &app, [&, readyWatch, waitClock]() {
                if (!bridge.ready()) {
                    if (waitClock->elapsed() > 20000) {
                        readyWatch->stop();
                        qCritical() << "[persist] migration: engine never became ready";
                        QCoreApplication::exit(1);
                    }
                    return;
                }
                readyWatch->stop();
                delete waitClock;

                if (persistMigrateCheckMode) {
                    QTimer::singleShot(2500, &app, [&]() {
                        const bool migrated =
                            bridge.profileStore()->origin() == QLatin1String("migrated");
                        const bool done = migrate.done();
                        const bool ok = migrated && done;
                        const bool shot = preview.capture(QStringLiteral("33-migrate-relaunch"));
                        qInfo().noquote()
                            << "[persist] migration relaunch" << (ok ? "PASS" : "FAIL")
                            << "| origin:" << bridge.profileStore()->origin()
                            << "| done:" << done
                            << "| scenes:" << bridge.sceneCount()
                            << "| active:" << bridge.profileStore()->activeProfileName()
                            << "/" << bridge.profileStore()->activeCollectionName()
                            << "| screenshot:" << shot;
                        QCoreApplication::exit(ok ? 0 : 1);
                    });
                    return;
                }

                auto *tick = new QTimer(&app);
                tick->setInterval(100);
                auto *clock = new QElapsedTimer;
                clock->start();
                auto *started = new bool(false);
                // Discovery + plan run on the migrate bridge's worker; the
                // wizard's own refresh path, just without the prompt.
                migrate.refresh(false);
                QObject::connect(tick, &QTimer::timeout, &app, [&, tick, clock, started]() {
                    if (!*started) {
                        if (migrate.busy())
                            return;
                        if (migrate.canImport()) {
                            *started = true;
                            const bool queued = migrate.importNow();
                            qInfo().noquote()
                                << "[persist] migration import started | queued:" << queued
                                << "| plan:" << migrate.planId()
                                << "| scenes:" << migrate.counts().value(QStringLiteral("scenes")).toInt()
                                << "| sources:"
                                << migrate.counts().value(QStringLiteral("sources")).toInt();
                            return;
                        }
                        if (clock->elapsed() > 15000) {
                            tick->stop();
                            qCritical().noquote()
                                << "[persist] migration never became importable | error:"
                                << migrate.planError();
                            QCoreApplication::exit(1);
                        }
                        return;
                    }

                    const QString state = migrate.importState();
                    if (state == QLatin1String("applied")
                        || state == QLatin1String("failed")) {
                        tick->stop();
                        const bool migrated =
                            bridge.profileStore()->origin() == QLatin1String("migrated");
                        const bool done = migrate.done();
                        const bool ok = state == QLatin1String("applied") && migrated && done;
                        const bool shot = preview.capture(QStringLiteral("32-migrate-imported"));
                        qInfo().noquote()
                            << "[persist] migration import" << (ok ? "PASS" : "FAIL")
                            << "| state:" << state
                            << "| text:" << migrate.importText()
                            << "| origin:" << bridge.profileStore()->origin()
                            << "| done:" << done
                            << "| active:" << bridge.profileStore()->activeProfileName()
                            << "/" << bridge.profileStore()->activeCollectionName()
                            << "| scenes:" << bridge.sceneCount()
                            << "| screenshot:" << shot;
                        QCoreApplication::exit(ok ? 0 : 1);
                        return;
                    }
                    if (clock->elapsed() > 60000) {
                        tick->stop();
                        qCritical().noquote()
                            << "[persist] migration timed out in state:" << state;
                        QCoreApplication::exit(1);
                    }
                });
                tick->start();
            });
        readyWatch->start();
    }

    // Normal runs persist the user's workspace on close. Evidence runs save
    // explicitly at the point they want captured, so the saved fixture is not
    // overwritten by teardown.
    if (!restoreMode && !benchMode) {
        QObject::connect(&app, &QCoreApplication::aboutToQuit, &app,
                         [&dockLayout] { dockLayout.save(); });
    }
    // Unregister while the main window still exists. This is the normal path;
    // the explicit call after app.exec() is a fallback (the window may already
    // be gone when Qt.quit() closes it, which makes UnregisterHotKey fail with
    // an invalid HWND even though the hotkeys die with the thread).
    QObject::connect(&app, &QCoreApplication::aboutToQuit, &hotkeys,
                     [&hotkeys] { hotkeys.unregisterAll(); });

    exitCode = app.exec();

    // Stop the preflight worker before the window/QML teardown: free cancels a
    // run still in flight and bounds the wait (~3 s). The OBS import pool is
    // drained by its destructor; neither touches the engine after this point.
    preflight.stop();
    // Close the remote listener and join its worker before the settings /
    // engine bridges go away. The destructor repeats it (idempotent).
    remote.stopServer();
    // Release every global hotkey while the main window still exists.
    hotkeys.unregisterAll();
    // editor_close -> plugin_destroy -> editor HWND destroy, all on the GUI
    // thread, before Qt tears the window down.
    vst3.shutdown();
    // Close WebView2 while the Qt top-level still exists, then leave COM.
    browser.shutdown();
    // The service shutdown/free runs on a worker; the bridge stays alive until
    // after that so a late wake-up cannot touch a freed handle.
    tiktok.shutdown();
    } // QML engine, RHI and texture nodes destroyed here; COM is still initialised

    logCommit("shutdown");

    if (comReady)
        CoUninitialize();
    return exitCode;
}
