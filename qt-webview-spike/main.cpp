#include "webviewhost.h"

#include <QCommandLineParser>
#include <QDir>
#include <QFile>
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QSysInfo>
#include <QTextStream>

#include <windows.h>

#include <cstdio>

namespace {

QFile g_logFile;
QElapsedTimer g_processClock;

QString levelName(QtMsgType type)
{
    switch (type) {
    case QtDebugMsg:
        return QStringLiteral("DBG");
    case QtInfoMsg:
        return QStringLiteral("INF");
    case QtWarningMsg:
        return QStringLiteral("WRN");
    case QtCriticalMsg:
        return QStringLiteral("CRT");
    case QtFatalMsg:
        return QStringLiteral("FTL");
    }
    return QStringLiteral("???");
}

void messageHandler(QtMsgType type, const QMessageLogContext &, const QString &message)
{
    const QString line =
        QStringLiteral("[%1 ms %2] %3")
            .arg(g_processClock.isValid() ? g_processClock.elapsed() : 0, 6)
            .arg(levelName(type))
            .arg(message);
    std::fputs(qPrintable(line + QLatin1Char('\n')), stdout);
    std::fflush(stdout);
    if (g_logFile.isOpen()) {
        QTextStream stream(&g_logFile);
        stream << line << '\n';
        stream.flush();
    }
}

} // namespace

int main(int argc, char *argv[])
{
    g_processClock.start();

    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    const HRESULT comHr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    const bool comReady = SUCCEEDED(comHr);
    if (!comReady) {
        std::fprintf(stderr, "CoInitializeEx(STA) failed: 0x%08lx\n",
                     static_cast<unsigned long>(comHr));
    }

    QGuiApplication app(argc, argv);
    QCoreApplication::setApplicationName(QStringLiteral("FerrousWebViewSpike"));
    QCoreApplication::setOrganizationName(QStringLiteral("Ferrous"));

    QCommandLineParser parser;
    parser.setApplicationDescription(
        QStringLiteral("Qt 6.8.3 QML + WebView2 child-HWND dock risk spike"));
    parser.addHelpOption();
    QCommandLineOption phaseOption(
        QStringLiteral("phase"),
        QStringLiteral("interactive | auto (scripted evidence run)"),
        QStringLiteral("phase"), QStringLiteral("interactive"));
    QCommandLineOption shotsOption(QStringLiteral("shots"),
                                   QStringLiteral("Screenshot/log output directory"),
                                   QStringLiteral("dir"), QStringLiteral("shots"));
    QCommandLineOption bgOption(
        QStringLiteral("bg"),
        QStringLiteral("dark (set DefaultBackgroundColor) | default (leave white)"),
        QStringLiteral("mode"), QStringLiteral("dark"));
    QCommandLineOption dwellOption(QStringLiteral("dwell"),
                                   QStringLiteral("Extra wait before/after automation (ms)"),
                                   QStringLiteral("ms"), QStringLiteral("0"));
    QCommandLineOption hideUntilReadyOption(
        QStringLiteral("hide-until-ready"),
        QStringLiteral("Keep the native WebView2 child hidden until navigation completes"));
    parser.addOption(phaseOption);
    parser.addOption(shotsOption);
    parser.addOption(bgOption);
    parser.addOption(dwellOption);
    parser.addOption(hideUntilReadyOption);
    parser.process(app);

    const QString phase = parser.value(phaseOption).trimmed().toLower();
    const QString shotsDir = QDir(parser.value(shotsOption)).absolutePath();
    const bool darkBackground = parser.value(bgOption).trimmed().toLower()
        != QStringLiteral("default");
    const int dwellMs = parser.value(dwellOption).toInt();

    QDir().mkpath(shotsDir);
    g_logFile.setFileName(QDir(shotsDir).filePath(QStringLiteral("run.log")));
    g_logFile.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text);
    qInstallMessageHandler(messageHandler);

    qInfo().noquote() << "=== Ferrous Qt/WebView2 spike ===";
    qInfo().noquote() << "process started; Qt" << qVersion() << "OS" << QSysInfo::prettyProductName();
    qInfo().noquote() << "phase" << phase << "shots" << shotsDir << "bg"
                      << (darkBackground ? "dark #14151a" : "WebView2 default (white)")
                      << "dwell" << dwellMs << "ms";
    qInfo().noquote() << "COM STA initialized:" << (comReady ? "yes" : "no");

    QQuickStyle::setStyle(QStringLiteral("Basic"));

    WebViewHost host;
    host.configure(phase, shotsDir, darkBackground, dwellMs,
                   parser.isSet(hideUntilReadyOption));

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("bridge"), &host);
    engine.rootContext()->setContextProperty(QStringLiteral("spikeAuto"),
                                             phase == QStringLiteral("auto"));
    engine.rootContext()->setContextProperty(QStringLiteral("spikePhase"), phase);

    QObject::connect(
        &engine, &QQmlApplicationEngine::objectCreationFailed, &app,
        [] {
            qCritical() << "QML object creation failed";
            QCoreApplication::exit(2);
        },
        Qt::QueuedConnection);

    engine.loadFromModule(QStringLiteral("FerrousWebViewSpike"), QStringLiteral("Main"));
    if (engine.rootObjects().isEmpty()) {
        qCritical() << "no QML root object";
        host.shutdown();
        if (comReady) {
            CoUninitialize();
        }
        return 2;
    }

    const int exitCode = app.exec();

    qInfo() << "[main] event loop exited with" << exitCode << "; tearing down";
    host.shutdown();
    if (comReady) {
        CoUninitialize();
    }
    qInfo().noquote() << "[main] clean exit after" << g_processClock.elapsed()
                      << "ms; log:" << g_logFile.fileName();
    g_logFile.close();
    qInstallMessageHandler(nullptr);
    return exitCode;
}
