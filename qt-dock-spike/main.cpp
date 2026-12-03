#include "src/TestController.h"

#include <kddockwidgets/Config.h>
#include <kddockwidgets/KDDockWidgets.h>
#include <kddockwidgets/core/ViewFactory.h>
#include <kddockwidgets/qtquick/Platform.h>

#include <QCommandLineParser>
#include <QDir>
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTimer>

#include <cstdio>

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    QCoreApplication::setApplicationName("FerrousDockSpike");
    QCoreApplication::setOrganizationName("Ferrous");

    QCommandLineParser parser;
    parser.setApplicationDescription("Ferrous Studio Qt Quick docking risk spike");
    parser.addHelpOption();
    QCommandLineOption phaseOption("phase", "run1 | restore | dpi | interactive", "phase",
                                   "interactive");
    QCommandLineOption shotsOption("shots", "Screenshot/report output directory", "dir", "shots");
    QCommandLineOption layoutOption("layout", "Layout JSON path", "file", "shots/ferrous-layout.json");
    QCommandLineOption badLayoutOption("bad-layout", "Mutated layout for restore probe", "file",
                                       "shots/ferrous-layout-bad.json");
    QCommandLineOption qmlOption("qml", "Load an alternative QML file (debugging)", "file");
    QCommandLineOption autoHideOption(
        "autohide", "Reproduce the KDDW QtQuick auto-hide flag crash (known defect)");
    parser.addOption(phaseOption);
    parser.addOption(shotsOption);
    parser.addOption(layoutOption);
    parser.addOption(badLayoutOption);
    parser.addOption(qmlOption);
    parser.addOption(autoHideOption);
    parser.process(app);

    const QString phase = parser.value(phaseOption);
    const QString shotsDir = QDir::current().absoluteFilePath(parser.value(shotsOption));
    const QString layoutPath = QDir::current().absoluteFilePath(parser.value(layoutOption));
    const QString badLayoutPath = QDir::current().absoluteFilePath(parser.value(badLayoutOption));
    QDir().mkpath(shotsDir);

    QQuickStyle::setStyle("Basic");

    KDDockWidgets::initFrontend(KDDockWidgets::FrontendType::QtQuick);

    auto flags = KDDockWidgets::Config::self().flags();
    flags |= KDDockWidgets::Config::Flag_AllowReorderTabs;
    flags |= KDDockWidgets::Config::Flag_TabsHaveCloseButton;
    if (parser.isSet(autoHideOption)) {
        // Known KDDW 2.5.1 QtQuick defect: either auto-hide flag crashes at QML load.
        flags |= KDDockWidgets::Config::Flag_AutoHideSupport;
    }
    KDDockWidgets::Config::self().setFlags(flags);

    // Segmented drop indicator (the modern dock-guide style).
    KDDockWidgets::Core::ViewFactory::s_dropIndicatorType =
        KDDockWidgets::DropIndicatorType::Segmented;

    QQmlApplicationEngine engine;

    QStringList importPaths;
    if (qEnvironmentVariableIsSet("KDDW_QML_IMPORT"))
        importPaths << qEnvironmentVariable("KDDW_QML_IMPORT");
    importPaths << QString::fromLatin1(SPIKE_KDDW_QML_IMPORT);
    for (const auto &path : importPaths)
        engine.addImportPath(path);
    qInfo().noquote() << "spike: QML import paths:" << importPaths.join(", ");

    KDDockWidgets::QtQuick::Platform::instance()->setQmlEngine(&engine);

    TestController controller(&engine);
    controller.setPhase(phase);
    controller.setShotsDir(shotsDir);
    controller.setLayoutPath(layoutPath);
    controller.setBadLayoutPath(badLayoutPath);
    engine.rootContext()->setContextProperty("spike", &controller);

    QObject::connect(&engine, &QQmlApplicationEngine::objectCreationFailed, &app,
                     [] { QCoreApplication::exit(1); },
                     Qt::QueuedConnection);

    const QUrl url = parser.isSet(qmlOption)
        ? QUrl::fromLocalFile(QFileInfo(parser.value(qmlOption)).absoluteFilePath())
        : QUrl(QStringLiteral("qrc:/qt/qml/FerrousDockSpike/qml/Main.qml"));
    qInfo().noquote() << "spike: loading" << url.toString();
    engine.load(url);
    qInfo().noquote() << "spike: engine.load returned; roots=" << engine.rootObjects().size();
    if (engine.rootObjects().isEmpty())
        return 1;

    if (auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst())) {
        qInfo().noquote() << "spike: main window" << window->geometry()
                          << "dpr=" << window->devicePixelRatio();
    }

    return app.exec();
}
