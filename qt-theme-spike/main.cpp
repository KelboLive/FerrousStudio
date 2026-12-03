// Ferrous Studio theme parity spike.
//
// A tiny Qt 6.8/QML reproduction of the egui shell's three themes. It is a
// scratch proof, deliberately self-contained: no engine, no FFI, no existing
// repository files touched.
//
//   ferrous_theme_spike --theme glass --shot shots/glass.png
//   ferrous_theme_spike --theme broadcast --dump-tokens tokens.json
//
// Window grabbing uses QQuickWindow::grabWindow(), so the saved image is the
// 1440x860 client area (no title bar).

#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QCommandLineParser>
#include <QCommandLineOption>
#include <QTimer>
#include <QImage>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QColor>
#include <QFont>
#include <QDebug>
#include <QRegularExpression>

#include <functional>
#include <memory>

namespace {

QJsonObject colorJson(const QColor &c)
{
    QJsonObject o;
    o.insert("r", c.red());
    o.insert("g", c.green());
    o.insert("b", c.blue());
    o.insert("a", c.alpha());
    o.insert("hex", c.name(QColor::HexArgb));
    return o;
}

QColor themeColor(QObject *theme, const char *name)
{
    return theme->property(name).value<QColor>();
}

QJsonArray blobJson(QObject *theme)
{
    QJsonArray out;
    const QVariantList blobs = theme->property("blobs").toList();
    for (const QVariant &entry : blobs) {
        const QVariantMap map = entry.toMap();
        QJsonObject b;
        b.insert("x", map.value("x").toDouble());
        b.insert("y", map.value("y").toDouble());
        b.insert("radius", map.value("radius").toDouble());
        b.insert("alpha", map.value("alpha").toInt());
        b.insert("color", colorJson(map.value("color").value<QColor>()));
        out.append(b);
    }
    return out;
}

QJsonObject tokenDump(QObject *theme)
{
    QJsonObject t;
    t.insert("source", "app/src/theme.rs");
    t.insert("theme", theme->property("themeName").toString());
    t.insert("themeKey", theme->property("themeKey").toString());
    t.insert("style", theme->property("style").toInt());
    t.insert("glassy", theme->property("glassy").toBool());
    t.insert("fullGlass", theme->property("fullGlass").toBool());
    t.insert("glassLevel", theme->property("glassLevel").toInt());
    t.insert("highContrast", theme->property("highContrast").toBool());

    for (const char *name : {"bg", "panel", "surface", "border", "text", "muted", "faint",
                             "accent", "accent2", "onAccentInk", "lineSoft", "chrome",
                             "panelFill", "hoverSurface", "pressedSurface", "hoverBorder",
                             "selectionFill", "track", "shadow"}) {
        t.insert(QString::fromLatin1(name), colorJson(themeColor(theme, name)));
    }

    t.insert("panelFillAlpha", theme->property("panelFillAlpha").toDouble());
    t.insert("chromeFillAlpha", theme->property("chromeFillAlpha").toDouble());
    t.insert("glassStrength", theme->property("glassStrength").toDouble());
    t.insert("glassBodyTopAlpha", theme->property("glassBodyTopAlpha").toDouble());
    t.insert("glassBodyEdgeAlpha", theme->property("glassBodyEdgeAlpha").toDouble());
    t.insert("glassSheenAlpha", theme->property("glassSheenAlpha").toDouble());
    t.insert("glassSheenEdgeAlpha", theme->property("glassSheenEdgeAlpha").toDouble());
    t.insert("radius", theme->property("radius").toDouble());
    t.insert("radiusSm", theme->property("radiusSm").toDouble());
    t.insert("tabHeight", theme->property("tabHeight").toDouble());
    t.insert("pad", theme->property("pad").toDouble());
    t.insert("gap", theme->property("gap").toDouble());
    t.insert("uppercaseHeaders", theme->property("uppercaseHeaders").toBool());
    t.insert("blobs", blobJson(theme));
    return t;
}

bool writeJson(const QString &path, const QJsonObject &obj)
{
    const QFileInfo info(path);
    QDir().mkpath(info.absolutePath());
    QFile f(path);
    if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        qWarning().noquote() << "cannot write" << info.absoluteFilePath();
        return false;
    }
    f.write(QJsonDocument(obj).toJson(QJsonDocument::Indented));
    qInfo().noquote() << "wrote" << info.absoluteFilePath();
    return true;
}

} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication::setHighDpiScaleFactorRoundingPolicy(
        Qt::HighDpiScaleFactorRoundingPolicy::PassThrough);

    QGuiApplication app(argc, argv);
    QGuiApplication::setApplicationName(QStringLiteral("Ferrous Theme Spike"));
    QGuiApplication::setOrganizationName(QStringLiteral("Ferrous"));

    QQuickStyle::setStyle(QStringLiteral("Basic"));

    QFont appFont(QStringLiteral("Segoe UI"));
    appFont.setPixelSize(12);
    app.setFont(appFont);

    QCommandLineParser parser;
    parser.setApplicationDescription("Ferrous Studio Qt theme parity spike");
    parser.addHelpOption();
    const QCommandLineOption themeOpt(
        QStringList{QStringLiteral("t"), QStringLiteral("theme")},
        QStringLiteral("Initial shell: graphite, glass or broadcast."),
        QStringLiteral("name"), QStringLiteral("graphite"));
    const QCommandLineOption sizeOpt(
        QStringList{QStringLiteral("s"), QStringLiteral("size")},
        QStringLiteral("Window client size WxH."),
        QStringLiteral("WxH"), QStringLiteral("1440x860"));
    const QCommandLineOption shotOpt(
        QStringLiteral("shot"),
        QStringLiteral("Grab the client area to a PNG and exit."),
        QStringLiteral("path"));
    const QCommandLineOption dumpOpt(
        QStringLiteral("dump-tokens"),
        QStringLiteral("Write the resolved theme tokens as JSON and exit."),
        QStringLiteral("path"));
    const QCommandLineOption glassOpt(
        QStringLiteral("glass-level"),
        QStringLiteral("Studio Glass level: 0 solid, 1 light, 2 full."),
        QStringLiteral("0|1|2"), QStringLiteral("2"));
    parser.addOption(themeOpt);
    parser.addOption(sizeOpt);
    parser.addOption(shotOpt);
    parser.addOption(dumpOpt);
    parser.addOption(glassOpt);
    parser.process(app);

    const QString themeName = parser.value(themeOpt).toLower();
    if (themeName != QLatin1String("graphite") && themeName != QLatin1String("glass")
        && themeName != QLatin1String("broadcast")) {
        qWarning().noquote() << "unknown theme" << themeName
                             << "(expected graphite, glass or broadcast)";
        return 2;
    }

    int width = 1440;
    int height = 860;
    static const QRegularExpression sizeRe(QStringLiteral("^(\\d+)x(\\d+)$"));
    const QRegularExpressionMatch match = sizeRe.match(parser.value(sizeOpt));
    if (!match.hasMatch()) {
        qWarning().noquote() << "size must be WxH, got" << parser.value(sizeOpt);
        return 2;
    }
    width = match.captured(1).toInt();
    height = match.captured(2).toInt();
    if (width < 320 || height < 240) {
        qWarning() << "window too small";
        return 2;
    }

    const QString shotPath = parser.value(shotOpt);
    const QString dumpPath = parser.value(dumpOpt);
    const int glassLevel = parser.value(glassOpt).toInt();
    if (glassLevel < 0 || glassLevel > 2) {
        qWarning() << "glass-level must be 0, 1 or 2";
        return 2;
    }

    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty(QStringLiteral("spikeWidth"), width);
    engine.rootContext()->setContextProperty(QStringLiteral("spikeHeight"), height);
    engine.rootContext()->setContextProperty(QStringLiteral("spikeTheme"), themeName);
    engine.rootContext()->setContextProperty(QStringLiteral("spikeGlassLevel"), glassLevel);
    engine.rootContext()->setContextProperty(QStringLiteral("spikeVisible"),
                                             dumpPath.isEmpty());

    engine.loadFromModule(QStringLiteral("FerrousThemeSpike"), QStringLiteral("Main"));
    if (engine.rootObjects().isEmpty()) {
        qWarning() << "QML failed to load";
        return 1;
    }

    QObject *const root = engine.rootObjects().constFirst();
    auto *const window = qobject_cast<QQuickWindow *>(root);

    if (!dumpPath.isEmpty()) {
        QObject *const theme = engine.singletonInstance<QObject *>(
            QStringLiteral("FerrousThemeSpike"), QStringLiteral("Theme"));
        if (!theme) {
            qWarning() << "Theme singleton unavailable";
            return 1;
        }
        return writeJson(dumpPath, tokenDump(theme)) ? 0 : 1;
    }

    if (!shotPath.isEmpty()) {
        if (!window) {
            qWarning() << "root object is not a window";
            return 1;
        }

        // Wait for exposure and for the Canvas backdrop's first paint before
        // grabbing. Retry a few times if the window manager is slow.
        auto attempt = std::make_shared<std::function<void(int)>>();
        *attempt = [&app, window, shotPath, attempt](int tries) {
            if (!window->isExposed() && tries > 0) {
                QTimer::singleShot(120, window, [attempt, tries] { (*attempt)(tries - 1); });
                return;
            }
            const QImage image = window->grabWindow();
            if (image.isNull() && tries > 0) {
                QTimer::singleShot(120, window, [attempt, tries] { (*attempt)(tries - 1); });
                return;
            }
            const QFileInfo info(shotPath);
            QDir().mkpath(info.absolutePath());
            if (image.isNull() || !image.save(info.absoluteFilePath(), "PNG")) {
                qWarning().noquote() << "could not save screenshot" << info.absoluteFilePath();
                app.exit(1);
                return;
            }
            qInfo().noquote() << "screenshot" << info.absoluteFilePath()
                              << image.width() << "x" << image.height()
                              << "dpr" << window->devicePixelRatio();
            app.quit();
        };
        QTimer::singleShot(1200, window, [attempt] { (*attempt)(20); });
    }

    return app.exec();
}
