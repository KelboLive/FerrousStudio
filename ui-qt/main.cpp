#include "enginebridge.h"
#include "previewcontroller.h"
#include "sharedpreviewcontroller.h"

#include <QDir>
#include <QFont>
#include <QFontDatabase>
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QSGRendererInterface>

#include <QDebug>
#include <QFileInfo>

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

} // namespace

int main(int argc, char *argv[])
{
    // PassThrough keeps QML's manual sizes stable on 125/150/200% displays.
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QGuiApplication app(argc, argv);
    QGuiApplication::setApplicationName(QStringLiteral("Ferrous Studio Qt Shell"));
    QGuiApplication::setApplicationVersion(QStringLiteral("0.2.0"));
    QGuiApplication::setOrganizationName(QStringLiteral("Ferrous"));
    QGuiApplication::setOrganizationDomain(QStringLiteral("ferrous.studio"));

    // Explicit D3D11 RHI. The preview is a separate D3D11 child swap chain, so
    // both sides stay on the same API family. Call before the first window.
    QQuickWindow::setGraphicsApi(QSGRendererInterface::Direct3D11);

    // Fully custom dark controls; Basic avoids a platform style that would add
    // its own hover/palette behaviour on top of Theme.qml.
    QQuickStyle::setStyle(QStringLiteral("Basic"));

    const QString uiFont = resolveUiFont();
    QFont appFont(uiFont);
    appFont.setPointSizeF(9.5);
    QGuiApplication::setFont(appFont);

    qInfo().noquote() << "font:" << uiFont << "| mono:" << monoFamily();
    qInfo() << "RHI: Direct3D11";

    const bool verifyMode = QCoreApplication::arguments().contains(QStringLiteral("--verify"));
    const bool benchMode = QCoreApplication::arguments().contains(QStringLiteral("--bench"));
    QString verifyDir = QDir(QCoreApplication::applicationDirPath())
                            .filePath(QStringLiteral("verify"));
    const int verifyDirIndex = QCoreApplication::arguments().indexOf(QStringLiteral("--verify-dir"));
    if (verifyDirIndex >= 0 && verifyDirIndex + 1 < QCoreApplication::arguments().size()) {
        verifyDir = QCoreApplication::arguments().at(verifyDirIndex + 1);
    }

    // Probe/start before the QML engine loads so the first binding already has
    // the status. A missing DLL or a failed engine start is non-fatal.
    EngineBridge bridge;
    qInfo().noquote() << "engine status:" << bridge.status();
    qInfo().noquote() << "engine path:" << bridge.libraryPath();
    qInfo().noquote() << "engine renderer:" << bridge.renderer()
                      << "| scenes:" << bridge.sceneCount()
                      << "| last error:" << bridge.lastError();

    PreviewController preview;
    preview.setShotsDir(verifyDir);
    // The shared-texture QSG path is the production default. The native child
    // HWND remains available as a diagnostic fallback and starts hidden.
    preview.setEnabled(false);

    SharedPreviewController sharedPreview;

    QQmlApplicationEngine qml;
    qml.rootContext()->setContextProperty(QStringLiteral("engineBridge"), &bridge);
    qml.rootContext()->setContextProperty(QStringLiteral("previewBridge"), &preview);
    qml.rootContext()->setContextProperty(QStringLiteral("sharedPreview"), &sharedPreview);
    qml.rootContext()->setContextProperty(QStringLiteral("verifyMode"), verifyMode);
    qml.rootContext()->setContextProperty(QStringLiteral("benchMode"), benchMode);
    qml.rootContext()->setContextProperty(QStringLiteral("verifyDir"), verifyDir);

    qml.loadFromModule(QStringLiteral("FerrousShell"), QStringLiteral("Main"));
    if (qml.rootObjects().isEmpty()) {
        qCritical() << "failed to load FerrousShell/Main";
        return 1;
    }

    if (auto *window = qobject_cast<QQuickWindow *>(qml.rootObjects().constFirst())) {
        window->resize(1440, 860);
        if (verifyMode) {
            // Deterministic position for PrintWindow evidence.
            window->setPosition(40, 40);
            window->requestActivate();
        }
    }

    if (verifyMode)
        qInfo().noquote() << "verify mode: screenshots ->" << QDir::toNativeSeparators(verifyDir);

    return app.exec();
}
