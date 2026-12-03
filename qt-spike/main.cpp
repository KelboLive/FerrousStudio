// Ferrous Studio Qt/QML hover benchmark.
//
// Shows a static, Ferrous-like dashboard built with Qt Quick Controls and
// hover feedback driven by HoverHandler + short ColorAnimations. Nothing
// animates on its own, so any frame rendered after the first one is caused by
// input (hover/press) or window-system events.
//
// Optional diagnostics (inactive unless FERROUS_BENCH_LOG is set): the app
// appends "<epoch_ms>,<frames>,<mouseMoves>,<mousePresses>" once per second
// from a plain 1 s QTimer. The timer writes a line and nothing else; it does
// not touch QML and does not dirty the scene. FERROUS_BENCH_STRESS=1 adds a
// tiny looping animation, used only to probe the maximum present rate.

#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QEvent>
#include <QFile>
#include <QTextStream>
#include <QElapsedTimer>
#include <QDateTime>
#include <QTimer>
#include <QDebug>
#include <atomic>

namespace {

QFile g_frameLog;
bool g_frameLogOpen = false;
QElapsedTimer g_clock;
qint64 g_totalFrames = 0;
qint64 g_startEpochMs = 0;
std::atomic<qint64> g_mouseMoves{0};
std::atomic<qint64> g_mousePresses{0};

// Counts pointer events that actually reach Qt, so a measurement can tell
// "the app stopped redrawing" apart from "input stopped arriving".
class InputCounter : public QObject
{
protected:
    bool eventFilter(QObject *obj, QEvent *ev) override
    {
        Q_UNUSED(obj);
        switch (ev->type()) {
        case QEvent::MouseMove:
            ++g_mouseMoves;
            break;
        case QEvent::MouseButtonPress:
            ++g_mousePresses;
            break;
        default:
            break;
        }
        return false;
    }
};

void flushStats()
{
    QTextStream ts(&g_frameLog);
    ts << (g_startEpochMs + g_clock.elapsed()) << ',' << g_totalFrames << ','
       << g_mouseMoves.load() << ',' << g_mousePresses.load() << '\n';
    ts.flush();
}

void countFrame()
{
    ++g_totalFrames;
}

} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    QGuiApplication::setApplicationName(QStringLiteral("Ferrous Qt QML benchmark"));
    QGuiApplication::setOrganizationName(QStringLiteral("Ferrous"));

    // Fully custom dark styling, so use the neutral Basic style rather than a
    // platform style that would add its own hover effects.
    QQuickStyle::setStyle(QStringLiteral("Basic"));

    const QString logPath = qEnvironmentVariable("FERROUS_BENCH_LOG");
    if (!logPath.isEmpty()) {
        g_frameLog.setFileName(logPath);
        if (g_frameLog.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text)) {
            g_frameLogOpen = true;
            g_clock.start();
            g_startEpochMs = QDateTime::currentMSecsSinceEpoch();
            flushStats();
            auto *timer = new QTimer(&app);
            timer->setTimerType(Qt::PreciseTimer);
            timer->setInterval(1000);
            QObject::connect(timer, &QTimer::timeout, [] { flushStats(); });
            timer->start();
        } else {
            qWarning() << "cannot open" << logPath;
        }
    }

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("benchStress"),
                                             qEnvironmentVariable("FERROUS_BENCH_STRESS") == QLatin1String("1"));

    // Optional window size for the redraw-scaling check, "WxH".
    int benchWidth = 1440;
    int benchHeight = 860;
    const QStringList size = qEnvironmentVariable("FERROUS_BENCH_SIZE").split(QLatin1Char('x'), Qt::SkipEmptyParts);
    if (size.size() == 2) {
        const int w = size.at(0).toInt();
        const int h = size.at(1).toInt();
        if (w >= 800 && h >= 600) {
            benchWidth = w;
            benchHeight = h;
        }
    }
    engine.rootContext()->setContextProperty(QStringLiteral("benchWidth"), benchWidth);
    engine.rootContext()->setContextProperty(QStringLiteral("benchHeight"), benchHeight);

    engine.loadFromModule("FerrousSpike", "Main");
    if (engine.rootObjects().isEmpty())
        return 1;

    if (auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst())) {
        QObject::connect(window, &QQuickWindow::frameSwapped, window,
                         [] { countFrame(); }, Qt::DirectConnection);
    }

    static InputCounter inputCounter;
    app.installEventFilter(&inputCounter);

    QObject::connect(&app, &QGuiApplication::aboutToQuit, [] {
        if (g_frameLogOpen)
            flushStats();
    });

    return app.exec();
}
