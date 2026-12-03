#include "previewcontroller.h"

#include <QGuiApplication>
#include <QDir>
#include <QFile>
#include <QMutex>
#include <QMutexLocker>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QSGRendererInterface>
#include <QTimer>

#include <cstdio>

namespace {

QFile *g_logFile = nullptr;
QMutex g_logMutex;

void spikeMessageHandler(QtMsgType type, const QMessageLogContext &context,
                         const QString &message)
{
    const QString line = qFormatLogMessage(type, context, message);
    const QByteArray utf8 = line.toUtf8();
    {
        QMutexLocker locker(&g_logMutex);
        if (g_logFile && g_logFile->isOpen()) {
            g_logFile->write(utf8);
            g_logFile->write("\n");
            g_logFile->flush();
        }
    }
    std::fprintf(stderr, "%s\n", utf8.constData());
    std::fflush(stderr);
}

} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QGuiApplication app(argc, argv);
    app.setApplicationName(QStringLiteral("FerrousPreviewSpike"));
    app.setApplicationVersion(QStringLiteral("0.1.0"));
    app.setOrganizationName(QStringLiteral("Ferrous"));

    QQuickStyle::setStyle(QStringLiteral("Fusion"));
    QQuickWindow::setGraphicsApi(QSGRendererInterface::Direct3D11);

    const QStringList arguments = app.arguments();
    const bool demoMode = arguments.contains(QStringLiteral("--demo"));

    QString shotsDir;
    const int outIndex = arguments.indexOf(QStringLiteral("--out"));
    if (outIndex >= 0 && outIndex + 1 < arguments.size()) {
        shotsDir = arguments.at(outIndex + 1);
    } else {
        shotsDir = QStringLiteral("shots");
    }
    QDir().mkpath(shotsDir);

    static QFile logFile(QDir(shotsDir).filePath(QStringLiteral("run.log")));
    if (logFile.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text)) {
        g_logFile = &logFile;
        qSetMessagePattern(QStringLiteral("[%{time hh:mm:ss.zzz}] %{type} %{message}"));
        qInstallMessageHandler(spikeMessageHandler);
    }

    qInfo().noquote() << QStringLiteral("[main] Qt %1 | demo=%2 | shots=%3")
                             .arg(QString::fromLatin1(qVersion()))
                             .arg(demoMode ? 1 : 0)
                             .arg(shotsDir);

    PreviewController controller;
    controller.setShotsDir(shotsDir);

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("previewBridge"), &controller);
    engine.rootContext()->setContextProperty(QStringLiteral("spikeDemoMode"), demoMode);

    engine.loadFromModule("FerrousPreviewSpike", "Main");
    if (engine.rootObjects().isEmpty()) {
        std::fprintf(stderr, "[main] failed to load QML root object\n");
        return 1;
    }

    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst());
    if (window) {
        QTimer::singleShot(150, window, [window]() {
            window->requestActivate();
            window->raise();
            if (window->rendererInterface()) {
                const auto api = window->rendererInterface()->graphicsApi();
                const char *name = "unknown";
                switch (api) {
                case QSGRendererInterface::Direct3D11: name = "Direct3D11"; break;
                case QSGRendererInterface::Direct3D12: name = "Direct3D12"; break;
                case QSGRendererInterface::OpenGL: name = "OpenGL"; break;
                case QSGRendererInterface::Vulkan: name = "Vulkan"; break;
                case QSGRendererInterface::Software: name = "Software"; break;
                default: break;
                }
                qInfo().noquote() << "[main] Qt Quick RHI graphics API:" << name
                                  << "(" << int(api) << ")";
            }
        });
    }

    return app.exec();
}
