#include "spikecontroller.h"

#include <QDir>
#include <QFile>
#include <QGuiApplication>
#include <QMutex>
#include <QMutexLocker>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTextStream>
#include <QTime>
#include <QTimer>

#include <cstdio>

namespace {

QMutex g_logMutex;
QFile *g_logFile = nullptr;

const char *levelName(QtMsgType type)
{
    switch (type) {
    case QtDebugMsg: return "debug";
    case QtInfoMsg: return "info";
    case QtWarningMsg: return "warn";
    case QtCriticalMsg: return "error";
    case QtFatalMsg: return "fatal";
    }
    return "log";
}

void messageHandler(QtMsgType type, const QMessageLogContext &, const QString &message)
{
    const QString line = QStringLiteral("%1 [%2] %3")
                             .arg(QTime::currentTime().toString(QStringLiteral("HH:mm:ss.zzz")),
                                  QString::fromLatin1(levelName(type)), message);

    {
        QMutexLocker locker(&g_logMutex);
        if (g_logFile && g_logFile->isOpen()) {
            g_logFile->write(line.toUtf8());
            g_logFile->write("\n");
            g_logFile->flush();
        }
    }

    std::fprintf(stderr, "%s\n", line.toLocal8Bit().constData());
    std::fflush(stderr);
}

void printUsage()
{
    std::fprintf(stderr,
                 "QtTextureSpike [--demo] [--out <dir>] [--format bgra8|rgba8|rgba16f]\n"
                 "  --demo     run the scripted 16 s evidence sequence and quit\n"
                 "  --out      screenshot/log directory (default: ./shots)\n"
                 "  --format   initial producer format (default: bgra8)\n");
}

} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    QCoreApplication::setApplicationName(QStringLiteral("QtTextureSpike"));
    QCoreApplication::setApplicationVersion(QStringLiteral("0.1.0"));

    bool demo = false;
    bool captureEnabled = true;
    bool screenOnlyCaptures = false;
    int runSeconds = 0;
    QString outputDir = QDir::current().filePath(QStringLiteral("shots"));
    QString format = QStringLiteral("bgra8");

    const QStringList args = app.arguments();
    for (int i = 1; i < args.size(); ++i) {
        const QString &arg = args.at(i);
        if (arg == QLatin1String("--demo")) {
            demo = true;
        } else if (arg == QLatin1String("--no-capture")) {
            captureEnabled = false;
        } else if (arg == QLatin1String("--screen-only")) {
            screenOnlyCaptures = true;
        } else if (arg == QLatin1String("--seconds") && i + 1 < args.size()) {
            runSeconds = args.at(++i).toInt();
        } else if (arg == QLatin1String("--out") && i + 1 < args.size()) {
            outputDir = args.at(++i);
        } else if (arg == QLatin1String("--format") && i + 1 < args.size()) {
            format = args.at(++i);
        } else if (arg == QLatin1String("--help") || arg == QLatin1String("-h")) {
            printUsage();
            return 0;
        } else {
            std::fprintf(stderr, "Unknown argument: %s\n", arg.toLocal8Bit().constData());
            printUsage();
            return 2;
        }
    }

    QDir().mkpath(outputDir);
    g_logFile = new QFile(QDir(outputDir).filePath(QStringLiteral("run.log")));
    if (!g_logFile->open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text)) {
        delete g_logFile;
        g_logFile = nullptr;
    }
    qInstallMessageHandler(messageHandler);

    qInfo().noquote() << "[startup] QtTextureSpike"
                      << QCoreApplication::applicationVersion();
    qInfo().noquote() << "[startup] Qt" << qVersion()
                      << "| demo" << (demo ? "yes" : "no")
                      << "| format" << format
                      << "| out" << QDir(outputDir).absolutePath();

    // Force Qt Quick onto D3D11 so the imported native texture and the RHI
    // device live in the same API family. QSG_RHI_BACKEND is the runtime
    // equivalent and is useful to keep in the environment for diagnostics.
    qputenv("QSG_RHI_BACKEND", "d3d11");
    QQuickWindow::setGraphicsApi(QSGRendererInterface::Direct3D11);
    QQuickStyle::setStyle(QStringLiteral("Basic"));

    SpikeController controller;
    controller.setOutputDir(outputDir);
    controller.setInitialFormat(format);
    controller.setDemo(demo);
    controller.setCaptureEnabled(captureEnabled);
    controller.setScreenOnlyCaptures(screenOnlyCaptures);

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("spike"), &controller);

    QObject::connect(
        &engine, &QQmlApplicationEngine::objectCreated, &app,
        [&controller](QObject *object, const QUrl &url) {
            if (!object) {
                qCritical().noquote() << "[startup] failed to load" << url;
                QCoreApplication::exit(3);
                return;
            }
            controller.attach(object);
        },
        Qt::QueuedConnection);

    engine.loadFromModule(QStringLiteral("FerrousTextureSpike"), QStringLiteral("Main"));
    if (engine.rootObjects().isEmpty()) {
        qCritical() << "[startup] no root objects; QML module failed to load";
        return 1;
    }

    if (runSeconds > 0) {
        QTimer::singleShot(runSeconds * 1000, &app, [] { QCoreApplication::quit(); });
    }

    const int result = app.exec();

    controller.shutdown();
    qInfo() << "[shutdown] event loop returned" << result;
    // Keep the message handler installed: the QML engine (and therefore the
    // scene graph / imported textures) is destroyed after main returns. The
    // handler falls back to stderr once the log file is closed.
    delete g_logFile;
    g_logFile = nullptr;
    return result;
}
