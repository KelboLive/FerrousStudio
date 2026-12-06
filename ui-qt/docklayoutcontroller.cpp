#include "docklayoutcontroller.h"

#include <kddockwidgets/Config.h>
#include <kddockwidgets/KDDockWidgets.h>
#include <kddockwidgets/LayoutSaver.h>
#include <kddockwidgets/kddockwidgets_version.h>
#include <kddockwidgets/core/DockRegistry.h>
#include <kddockwidgets/core/DockWidget.h>
#include <kddockwidgets/core/FloatingWindow.h>
#include <kddockwidgets/core/Group.h>
#include <kddockwidgets/core/MainWindow.h>
#include <kddockwidgets/core/View.h>

#include <QCoreApplication>
#include <QDateTime>
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QHash>
#include <QJsonArray>
#include <QJsonDocument>
#include <QPixmap>
#include <QQmlApplicationEngine>
#include <QQuickWindow>
#include <QSaveFile>
#include <QScreen>
#include <QSet>
#include <QStandardPaths>
#include <QWindow>

#include <algorithm>
#include <cmath>

namespace {

constexpr const char *kSchema = "ferrous.dock-layout";
// v11: the Ferrous Link panel (`link`) joins the workspace as a closed tab in
// the Stats group; the manifest is now seventeen ids. A v10 (or older) file
// cannot name the new dock, so it is refused before LayoutSaver sees it and the
// default layout wins.
// v12: the approved composition (docs/mockups/ui-studio-v4.html) replaces the
// pre-mockup default: Scenes 176 | Sources 226 | Preview | Stats 186 with the
// audio band full width. A v11 file holds the old geometry (Scenes/Sources
// stacked at 250, Controls 340, Mixer + Stats sharing the bottom), so it is
// refused once and the new default applies; Reset to default also rebuilds it.
// v13: v12 builds wrote a default back through LayoutSaver's relative-size
// round trip, which collapsed the Scenes column to its 80 px minimum. That
// envelope is refused too, so the declarative default (fitted in QML) is the
// one that ships.
// v14: v12/v13 were dev-only envelopes; v13 still recorded the 80 px Scenes
// column because the fit ran before KDDW redistributed the nested splits. The
// shell now re-fits once the layout settles, so any envelope written before
// that fix is refused once more.
constexpr int kSchemaVersion = 14;
constexpr const char *kMainWindowName = "FerrousMain";

QString kddwVersion()
{
    return QStringLiteral(KDDOCKWIDGETS_VERSION_STRING);
}

QString dockTitle(const QString &name)
{
    if (name == QStringLiteral("scenes"))
        return QStringLiteral("Scenes");
    if (name == QStringLiteral("sources"))
        return QStringLiteral("Sources");
    if (name == QStringLiteral("preview"))
        return QStringLiteral("Preview");
    if (name == QStringLiteral("controls"))
        return QStringLiteral("Controls");
    if (name == QStringLiteral("properties"))
        return QStringLiteral("Properties");
    if (name == QStringLiteral("mixer"))
        return QStringLiteral("Mixer");
    if (name == QStringLiteral("stats"))
        return QStringLiteral("Stats");
    if (name == QStringLiteral("performance"))
        return QStringLiteral("Performance");
    if (name == QStringLiteral("link"))
        return QStringLiteral("Ferrous Link");
    if (name == QStringLiteral("browser"))
        return QStringLiteral("Browser");
    if (name == QStringLiteral("soundboard"))
        return QStringLiteral("Soundboard");
    if (name == QStringLiteral("tiktok"))
        return QStringLiteral("TikTok LIVE");
    if (name == QStringLiteral("tiktok-chat"))
        return QStringLiteral("TikTok LIVE Chat");
    if (name == QStringLiteral("vst3"))
        return QStringLiteral("VST3");
    if (name == QStringLiteral("filters"))
        return QStringLiteral("Filters");
    if (name == QStringLiteral("multiview"))
        return QStringLiteral("Multiview");
    if (name == QStringLiteral("vertical"))
        return QStringLiteral("Vertical");
    return name;
}

// ---------------------------------------------------------------- plan model
//
// `ferrous.layout.plan/1`, as emitted by `ferrous_migrate_layout_json` (the
// crate's layout.rs): a neutral tree of `tabs` / `split` / `grid` nodes, a
// `floating[]` list with egui-point rects, the `groups[]` / `docks[]` summary
// and the Simple-mode flag. Dock ids are the same ids the manifest uses, so
// nothing here matches on titles.
constexpr const char *kPlanSchema = "ferrous.layout.plan/1";

struct PlanNode {
    enum class Kind { Tabs, Split, Grid, Drop };
    Kind kind = Kind::Tabs;
    // split: "horizontal" | "vertical"; grid: 1..n columns.
    QString dir = QStringLiteral("horizontal");
    int columns = 1;
    QStringList tabs;
    int active = 0;
    double share = 1.0;
    QVector<PlanNode> children;
};

struct PlanSurface {
    PlanNode tree;
    QRect rect;      // egui points; null when the window had no saved rect
    QSize defaultSize;
};

struct PlanDocument {
    bool hasMain = false;
    PlanNode main;
    QVector<PlanSurface> floating;
    QHash<QString, QString> placement;   // id -> "docked" | "floating"
    QHash<QString, QString> declared;    // docks[].state
    QStringList notCarried;
    QStringList warnings;
    bool simpleMode = false;
    int tabGroups = 0;
    int openCount = 0;
};

double planNumber(const QJsonValue &value, double fallback)
{
    if (!value.isDouble())
        return fallback;
    const double number = value.toDouble();
    return std::isfinite(number) ? number : fallback;
}

void collectIds(const PlanNode &node, QStringList *out)
{
    if (node.kind == PlanNode::Kind::Tabs) {
        out->append(node.tabs);
        return;
    }
    for (const PlanNode &child : node.children)
        collectIds(child, out);
}

void collectTabSets(const PlanNode &node, QSet<QString> *sets)
{
    if (node.kind == PlanNode::Kind::Tabs) {
        QStringList sorted = node.tabs;
        std::sort(sorted.begin(), sorted.end());
        sets->insert(sorted.join(QLatin1Char('\x1f')));
        return;
    }
    for (const PlanNode &child : node.children)
        collectTabSets(child, sets);
}

// Drops empty leaves (a group whose only docks were custom ids) and joins
// single-child splits, mirroring the crate's own tidy().
PlanNode tidyNode(PlanNode node)
{
    if (node.kind == PlanNode::Kind::Tabs)
        return node.tabs.isEmpty() ? PlanNode {} : node;
    if (node.kind == PlanNode::Kind::Drop)
        return node;

    QVector<PlanNode> kids;
    for (PlanNode child : node.children) {
        child = tidyNode(child);
        if (child.kind != PlanNode::Kind::Drop && !(child.kind == PlanNode::Kind::Tabs
                                                    && child.tabs.isEmpty())) {
            kids.append(child);
        }
    }
    node.children = kids;
    if (kids.isEmpty()) {
        PlanNode drop;
        drop.kind = PlanNode::Kind::Drop;
        return drop;
    }
    if (kids.size() == 1)
        return kids.constFirst();
    return node;
}

bool parsePlanNode(const QJsonValue &value, PlanDocument *doc, int depth, PlanNode *out,
                   QString *error)
{
    const auto fail = [error](const QString &message) {
        if (error)
            *error = message;
        return false;
    };
    if (!value.isObject())
        return fail(QStringLiteral("a layout node is not an object"));
    if (depth > 32)
        return fail(QStringLiteral("the layout plan is nested deeper than 32 levels"));

    const QJsonObject object = value.toObject();
    const QString type = object.value(QStringLiteral("type")).toString();

    if (type == QStringLiteral("tabs")) {
        const QJsonArray tabs = object.value(QStringLiteral("tabs")).toArray();
        if (tabs.isEmpty())
            return fail(QStringLiteral("a tab group in the layout plan has no docks"));
        // `active` indexes the *saved* list, which can include dropped custom
        // docks; keep the mapping so the current tab survives the drop.
        const int savedActive = object.value(QStringLiteral("active")).toInt(0);
        if (savedActive < 0 || savedActive >= tabs.size())
            return fail(QStringLiteral("tab group active index %1 is out of range for %2 tab(s)")
                            .arg(savedActive)
                            .arg(tabs.size()));
        const QStringList manifest = DockLayoutController::panelNames();
        int active = 0;
        for (int i = 0; i < tabs.size(); ++i) {
            const QString id = tabs.at(i).toString();
            if (id.isEmpty())
                return fail(QStringLiteral("a tab group in the layout plan names an empty dock id"));
            if (id.startsWith(QLatin1String("custom-"))) {
                // The classic app's user-defined browser docks have no Qt
                // equivalent; they are reported, never applied.
                if (!doc->notCarried.contains(id))
                    doc->notCarried.append(id);
                continue;
            }
            if (!manifest.contains(id))
                return fail(QStringLiteral("unknown dock id '%1' in the layout plan").arg(id));
            if (doc->placement.contains(id))
                return fail(QStringLiteral("dock '%1' appears more than once in the layout plan")
                                .arg(id));
            doc->placement.insert(id, QStringLiteral("docked"));
            if (i == savedActive)
                active = out->tabs.size();
            out->tabs.append(id);
        }
        out->kind = PlanNode::Kind::Tabs;
        out->active = out->tabs.isEmpty() ? 0 : qBound(0, active, out->tabs.size() - 1);
        if (out->tabs.isEmpty()) {
            out->kind = PlanNode::Kind::Drop;
            return true;
        }
        ++doc->tabGroups;
        return true;
    }

    if (type == QStringLiteral("split")) {
        const QString dir = object.value(QStringLiteral("dir")).toString();
        if (dir == QStringLiteral("vertical")) {
            out->dir = QStringLiteral("vertical");
        } else if (dir == QStringLiteral("horizontal") || dir.isEmpty()) {
            out->dir = QStringLiteral("horizontal");
        } else {
            doc->warnings.append(
                QStringLiteral("split direction '%1' is not known; it was applied as horizontal")
                    .arg(dir));
            out->dir = QStringLiteral("horizontal");
        }
        const QJsonArray children = object.value(QStringLiteral("children")).toArray();
        if (children.isEmpty())
            return fail(QStringLiteral("a split in the layout plan has no children"));
        for (const QJsonValue &childValue : children) {
            if (!childValue.isObject())
                return fail(QStringLiteral("a split child is not an object"));
            const QJsonObject child = childValue.toObject();
            const double share = planNumber(child.value(QStringLiteral("share")), 1.0);
            if (!(share > 0.0))
                return fail(QStringLiteral("a split share is %1; shares must be positive")
                                .arg(share));
            PlanNode kid;
            if (!parsePlanNode(child.value(QStringLiteral("node")), doc, depth + 1, &kid, error))
                return false;
            kid.share = share;
            out->children.append(kid);
        }
        out->kind = PlanNode::Kind::Split;
        return true;
    }

    if (type == QStringLiteral("grid")) {
        const int columns = object.value(QStringLiteral("columns")).toInt(1);
        if (columns < 1)
            return fail(QStringLiteral("a grid in the layout plan has %1 columns").arg(columns));
        const QJsonArray children = object.value(QStringLiteral("children")).toArray();
        if (children.isEmpty())
            return fail(QStringLiteral("a grid in the layout plan has no children"));
        out->columns = columns;
        for (const QJsonValue &childValue : children) {
            PlanNode kid;
            if (!parsePlanNode(childValue, doc, depth + 1, &kid, error))
                return false;
            out->children.append(kid);
        }
        out->kind = PlanNode::Kind::Grid;
        return true;
    }

    return fail(QStringLiteral("unknown layout node type '%1'").arg(type));
}

bool parsePlanDocument(const QJsonObject &root, PlanDocument *doc, QString *error)
{
    const auto fail = [error](const QString &message) {
        if (error)
            *error = message;
        return false;
    };

    if (root.value(QStringLiteral("schema")).toString() != QString::fromLatin1(kPlanSchema))
        return fail(QStringLiteral("not a %1 document (schema '%2')")
                        .arg(QString::fromLatin1(kPlanSchema),
                             root.value(QStringLiteral("schema")).toString()));
    doc->simpleMode = root.value(QStringLiteral("simple_mode")).toBool();

    const QJsonValue main = root.value(QStringLiteral("main"));
    if (main.isObject()) {
        PlanNode node;
        if (!parsePlanNode(main, doc, 0, &node, error))
            return false;
        node = tidyNode(node);
        if (node.kind != PlanNode::Kind::Drop) {
            doc->main = node;
            doc->hasMain = true;
        }
    }

    // Floating surfaces are separate windows. Their docks are marked
    // "floating" (not "docked") so the manifest check can tell them apart.
    for (const QJsonValue &value : root.value(QStringLiteral("floating")).toArray()) {
        if (!value.isObject())
            return fail(QStringLiteral("a floating window in the layout plan is not an object"));
        const QJsonObject surfaceObject = value.toObject();
        PlanSurface surface;
        if (!parsePlanNode(surfaceObject.value(QStringLiteral("tree")), doc, 0, &surface.tree,
                           error)) {
            return false;
        }
        surface.tree = tidyNode(surface.tree);
        if (surface.tree.kind == PlanNode::Kind::Drop)
            continue;
        QStringList ids;
        collectIds(surface.tree, &ids);
        for (const QString &id : ids) {
            doc->placement.insert(id, QStringLiteral("floating"));
        }
        const QJsonValue rectValue = surfaceObject.value(QStringLiteral("rect"));
        if (rectValue.isObject()) {
            const QJsonObject rect = rectValue.toObject();
            const double x = planNumber(rect.value(QStringLiteral("x")), 0.0);
            const double y = planNumber(rect.value(QStringLiteral("y")), 0.0);
            const double w = planNumber(rect.value(QStringLiteral("w")), -1.0);
            const double h = planNumber(rect.value(QStringLiteral("h")), -1.0);
            if (!(w > 0.0) || !(h > 0.0)) {
                return fail(QStringLiteral("floating window '%1' has an invalid rect (%2 x %3)")
                                .arg(surfaceObject.value(QStringLiteral("id")).toString())
                                .arg(w)
                                .arg(h));
            }
            surface.rect = QRect(qRound(x), qRound(y), qRound(w), qRound(h));
        }
        const QJsonObject defaultSize =
            surfaceObject.value(QStringLiteral("default_size")).toObject();
        const int dw = defaultSize.value(QStringLiteral("w")).toInt(380);
        const int dh = defaultSize.value(QStringLiteral("h")).toInt(300);
        surface.defaultSize = QSize(qMax(120, dw), qMax(90, dh));
        doc->floating.append(surface);
    }

    if (!doc->hasMain && doc->floating.isEmpty())
        return fail(QStringLiteral("the layout plan places no docks"));

    // The declared groups must describe tab groups that exist in the tree. A
    // one-id group that names a dock placed in a different group is a
    // contradiction and refuses the plan (the envelope's own group check has
    // the same property, so a bad plan cannot produce a fake "verified" state).
    QSet<QString> tabSets;
    if (doc->hasMain)
        collectTabSets(doc->main, &tabSets);
    for (const PlanSurface &surface : doc->floating)
        collectTabSets(surface.tree, &tabSets);
    QSet<QString> groupIds;
    for (const QJsonValue &value : root.value(QStringLiteral("groups")).toArray()) {
        const QJsonObject group = value.toObject();
        const QString groupId = group.value(QStringLiteral("id")).toString();
        if (!groupId.isEmpty() && groupIds.contains(groupId))
            return fail(QStringLiteral("tab group '%1' is declared twice").arg(groupId));
        groupIds.insert(groupId);
        QStringList ids;
        for (const QJsonValue &tab : group.value(QStringLiteral("tabs")).toArray()) {
            const QString id = tab.toString();
            if (!id.startsWith(QLatin1String("custom-"))
                && !DockLayoutController::panelNames().contains(id)) {
                return fail(QStringLiteral("tab group '%1' names unknown dock '%2'")
                                .arg(groupId, id));
            }
            ids.append(id);
        }
        if (ids.isEmpty())
            return fail(QStringLiteral("tab group '%1' lists no docks").arg(groupId));
        QStringList sorted = ids;
        std::sort(sorted.begin(), sorted.end());
        if (!tabSets.contains(sorted.join(QLatin1Char('\x1f')))) {
            return fail(QStringLiteral("tab group '%1' {%2} does not match any tab group in "
                                       "the layout tree")
                            .arg(groupId, ids.join(QLatin1Char(','))));
        }
    }

    // `docks[]` is the plan's own summary; a row may not contradict the tree.
    for (const QJsonValue &value : root.value(QStringLiteral("docks")).toArray()) {
        const QJsonObject row = value.toObject();
        const QString id = row.value(QStringLiteral("id")).toString();
        const QString state = row.value(QStringLiteral("state")).toString();
        if (id.startsWith(QLatin1String("custom-")))
            continue;
        if (!DockLayoutController::panelNames().contains(id))
            return fail(QStringLiteral("the layout plan's dock list names unknown dock '%1'")
                            .arg(id));
        if (state != QLatin1String("docked") && state != QLatin1String("floating")
            && state != QLatin1String("closed")) {
            return fail(QStringLiteral("dock '%1' has an unknown state '%2'").arg(id, state));
        }
        doc->declared.insert(id, state);
        const auto placed = doc->placement.constFind(id);
        if (state == QLatin1String("closed")) {
            if (placed != doc->placement.constEnd())
                return fail(QStringLiteral("dock '%1' is marked closed but appears in the layout")
                                .arg(id));
        } else if (placed == doc->placement.constEnd()) {
            return fail(QStringLiteral("dock '%1' is marked %2 but is not in the layout")
                            .arg(id, state));
        } else if (*placed != state) {
            return fail(QStringLiteral("dock '%1' is marked %2 but is placed %3")
                            .arg(id, state, *placed));
        }
    }

    doc->openCount = doc->placement.size();
    return true;
}

// --------------------------------------------------------------- plan builder
struct PlanBuilder {
    KDDockWidgets::Core::MainWindow *main = nullptr;
    // Non-null while a floating surface is being built: adds go into that
    // window (DockWidget::addDockWidgetToContainingWindow) instead of main.
    KDDockWidgets::Core::DockWidget *host = nullptr;
    QString prefilled;                 // dock already placed (floating rep)
    QStringList activeDocks;           // tab to make current after the build
    QString error;

    KDDockWidgets::Core::DockWidget *dock(const QString &id)
    {
        auto *found = KDDockWidgets::DockRegistry::self()->dockByName(id);
        if (!found && error.isEmpty())
            error = QStringLiteral("panel '%1' was not created by the shell").arg(id);
        return found;
    }

    void add(KDDockWidgets::Core::DockWidget *dw, KDDockWidgets::Location location,
             KDDockWidgets::Core::DockWidget *relativeTo, const QSize &preferred)
    {
        const KDDockWidgets::InitialOption option(preferred);
        if (host) {
            host->addDockWidgetToContainingWindow(dw, location, relativeTo, option);
        } else if (relativeTo) {
            main->addDockWidget(dw, location, relativeTo, option);
        } else {
            main->addDockWidget(dw, location);
        }
    }

    QString place(const PlanNode &node, KDDockWidgets::Location location,
                  KDDockWidgets::Core::DockWidget *relativeTo, const QSize &box)
    {
        if (!error.isEmpty())
            return QString();

        if (node.kind == PlanNode::Kind::Drop)
            return QString();

        if (node.kind == PlanNode::Kind::Tabs) {
            KDDockWidgets::Core::DockWidget *first = nullptr;
            int start = 0;
            if (!prefilled.isEmpty() && node.tabs.constFirst() == prefilled) {
                first = dock(prefilled);
                prefilled.clear();
                start = 1;
            }
            if (!first) {
                first = dock(node.tabs.constFirst());
                if (!first)
                    return QString();
                // Only the additive axis of the parent split is a size hint;
                // the orthogonal axis is the sibling's extent.
                add(first, location, relativeTo, box);
                start = 1;
            }
            for (int i = start; i < node.tabs.size(); ++i) {
                auto *other = dock(node.tabs.at(i));
                if (!other)
                    return QString();
                first->addDockWidgetAsTab(other);
            }
            if (node.tabs.size() > 1)
                activeDocks.append(node.tabs.at(node.active));
            return first->uniqueName();
        }

        if (node.kind == PlanNode::Kind::Grid) {
            // KDDW has no grid container: rows of nested splitters preserve
            // order and shares; a column resize no longer moves the row.
            const int columns = qMax(1, node.columns);
            PlanNode rows;
            rows.kind = PlanNode::Kind::Split;
            rows.dir = QStringLiteral("vertical");
            const int rowCount = (node.children.size() + columns - 1) / columns;
            for (int start = 0; start < node.children.size(); start += columns) {
                const int count = qMin(columns, node.children.size() - start);
                PlanNode row;
                row.kind = PlanNode::Kind::Split;
                row.dir = QStringLiteral("horizontal");
                row.share = 1.0 / rowCount;
                for (int c = 0; c < count; ++c) {
                    PlanNode kid = node.children.at(start + c);
                    kid.share = 1.0 / count;
                    row.children.append(kid);
                }
                rows.children.append(row);
            }
            return place(rows, location, relativeTo, box);
        }

        QString firstRep;
        QString previousRep;
        for (int i = 0; i < node.children.size(); ++i) {
            const PlanNode &kid = node.children.at(i);
            const bool horizontal = node.dir != QLatin1String("vertical");
            QSize kidBox = horizontal
                ? QSize(qMax(48, qRound(box.width() * kid.share)), box.height())
                : QSize(box.width(), qMax(32, qRound(box.height() * kid.share)));
            QString rep;
            if (i == 0) {
                rep = place(kid, location, relativeTo, kidBox);
            } else {
                auto *previous = dock(previousRep);
                if (!previous)
                    return QString();
                rep = place(kid,
                            horizontal ? KDDockWidgets::Location_OnRight
                                       : KDDockWidgets::Location_OnBottom,
                            previous, kidBox);
            }
            if (rep.isEmpty())
                return QString();
            if (i == 0)
                firstRep = rep;
            previousRep = rep;
        }
        return firstRep;
    }
};

// egui points and KDDW window geometry are both device-independent, so the
// conversion is 1:1 (multiplying by devicePixelRatio would double a 150 %
// window). The rect is clamped to a connected screen so a layout saved on a
// larger monitor cannot open a floating panel off-screen.
QRect floatingGeometryInLogicalPixels(const QRect &points, QScreen *screen)
{
    QRect rect = points;
    const QRect available = screen ? screen->availableGeometry() : QRect(0, 0, 1920, 1080);
    rect.setWidth(qBound(160, rect.width(), qMax(200, available.width() - 40)));
    rect.setHeight(qBound(120, rect.height(), qMax(160, available.height() - 40)));
    if (!available.contains(rect)) {
        if (rect.right() > available.right())
            rect.moveRight(available.right() - 8);
        if (rect.left() < available.left())
            rect.moveLeft(available.left() + 8);
        if (rect.bottom() > available.bottom())
            rect.moveBottom(available.bottom() - 8);
        if (rect.top() < available.top())
            rect.moveTop(available.top() + 8);
    }
    return rect;
}

} // namespace

DockLayoutController::DockLayoutController(QObject *parent)
    : QObject(parent)
{
}

bool DockLayoutController::available() const
{
    return QFileInfo::exists(m_storagePath);
}

void DockLayoutController::setStoragePath(const QString &path)
{
    if (m_storagePath == path)
        return;
    m_storagePath = path;
    emit storagePathChanged();
    emit availableChanged();
}

QStringList DockLayoutController::panelNames()
{
    return { QStringLiteral("scenes"), QStringLiteral("sources"),
             QStringLiteral("preview"), QStringLiteral("controls"),
             QStringLiteral("properties"), QStringLiteral("mixer"),
             QStringLiteral("stats"), QStringLiteral("performance"),
             QStringLiteral("link"), QStringLiteral("browser"),
             QStringLiteral("soundboard"), QStringLiteral("tiktok"),
             QStringLiteral("tiktok-chat"), QStringLiteral("vst3"),
             QStringLiteral("filters"), QStringLiteral("multiview"),
             QStringLiteral("vertical") };
}

QString DockLayoutController::panelTitle(const QString &name)
{
    return dockTitle(name);
}

void DockLayoutController::setStatus(const QString &status, const QString &error)
{
    if (m_statusText == status && m_lastError == error)
        return;
    m_statusText = status;
    m_lastError = error;
    emit statusTextChanged();
}

QQuickWindow *DockLayoutController::rootWindow() const
{
    if (!m_engine || m_engine->rootObjects().isEmpty())
        return nullptr;
    return qobject_cast<QQuickWindow *>(m_engine->rootObjects().constFirst());
}

QJsonObject DockLayoutController::buildEnvelope() const
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    const QStringList names = panelNames();

    QJsonArray panels;
    for (const QString &name : names) {
        auto *dock = registry->dockByName(name);
        QJsonObject panel {
            { "name", name },
            { "title", dockTitle(name) },
        };
        if (!dock) {
            panel["missing"] = true;
            panels.append(panel);
            continue;
        }

        QString groupId;
        QJsonArray groupNames;
        for (auto *group : registry->groups()) {
            const auto docks = group->dockWidgets();
            bool contains = false;
            for (auto *other : docks) {
                if (other == dock) {
                    contains = true;
                    break;
                }
            }
            if (!contains)
                continue;
            for (auto *other : docks)
                groupNames.append(other->uniqueName());
            if (!docks.isEmpty())
                groupId = docks.constFirst()->uniqueName();
            break;
        }

        panel["open"] = dock->isOpen();
        // A closed dock has no meaningful window placement; KDDW 2.5.1 can
        // report isFloating()==true for a dock that was tabbed and then
        // closed. Normalise it so the envelope stays stable.
        panel["floating"] = dock->isOpen() && dock->isFloating();
        panel["tabbed"] = dock->isTabbed();
        panel["tabIndex"] = dock->tabIndex();
        panel["groupId"] = groupId;
        panel["tabGroup"] = groupNames;
        panels.append(panel);
    }

    QJsonArray groups;
    for (auto *group : registry->groups()) {
        const auto docks = group->dockWidgets();
        if (docks.isEmpty())
            continue;
        QJsonArray groupDocks;
        QJsonArray tabOrder;
        for (auto *dock : docks) {
            groupDocks.append(dock->uniqueName());
            tabOrder.append(dock->title());
        }
        groups.append(QJsonObject {
            { "docks", groupDocks },
            { "tabOrder", tabOrder },
            { "currentIndex", group->currentIndex() },
        });
    }

    int openCount = 0;
    int floatingCount = 0;
    for (const auto &value : panels) {
        const auto panel = value.toObject();
        if (panel.value("open").toBool())
            ++openCount;
        if (panel.value("floating").toBool())
            ++floatingCount;
    }

    KDDockWidgets::LayoutSaver saver;
    const QByteArray bytes = saver.serializeLayout();
    const QJsonObject layout = QJsonDocument::fromJson(bytes).object();

    return QJsonObject {
        { "schema", QString::fromLatin1(kSchema) },
        { "schemaVersion", kSchemaVersion },
        { "app", QStringLiteral("FerrousStudio") },
        { "kddwVersion", kddwVersion() },
        { "qtVersion", QString::fromLatin1(qVersion()) },
        { "savedAt", QDateTime::currentDateTimeUtc().toString(Qt::ISODate) },
        { "layoutVersion", m_layoutVersion },
        { "workspace", QJsonObject {
                           { "panels", panels },
                           { "groups", groups },
                           { "openCount", openCount },
                           { "floatingCount", floatingCount },
                       } },
        { "layout", layout },
    };
}

bool DockLayoutController::validateEnvelope(const QJsonObject &envelope, QString *error) const
{
    const auto fail = [error](const QString &message) {
        if (error)
            *error = message;
        return false;
    };

    if (envelope.value("schema").toString() != QString::fromLatin1(kSchema))
        return fail(QStringLiteral("unknown schema '%1'").arg(envelope.value("schema").toString()));
    if (envelope.value("schemaVersion").toInt(-1) != kSchemaVersion)
        return fail(QStringLiteral("unsupported schemaVersion %1")
                        .arg(envelope.value("schemaVersion").toInt(-1)));
    if (envelope.value("kddwVersion").toString() != kddwVersion())
        return fail(QStringLiteral("KDDW version mismatch: file %1, linked %2")
                        .arg(envelope.value("kddwVersion").toString(), kddwVersion()));

    const QJsonObject layout = envelope.value("layout").toObject();
    if (layout.isEmpty())
        return fail(QStringLiteral("missing KDDW layout projection"));
    if (layout.value("serializationVersion").toInt(-1) != 3)
        return fail(QStringLiteral("unexpected KDDW serializationVersion %1 (pinned to 3)")
                        .arg(layout.value("serializationVersion").toInt(-1)));

    const QJsonArray mainWindows = layout.value("mainWindows").toArray();
    if (mainWindows.isEmpty())
        return fail(QStringLiteral("layout has no main window"));
    bool foundMain = false;
    for (const auto &value : mainWindows) {
        const auto window = value.toObject();
        if (window.value("uniqueName").toString() == QString::fromLatin1(kMainWindowName))
            foundMain = true;
    }
    if (!foundMain)
        return fail(QStringLiteral("layout is not anchored to %1")
                        .arg(QString::fromLatin1(kMainWindowName)));

    const QStringList manifestList = panelNames();
    const QSet<QString> manifest(manifestList.begin(), manifestList.end());

    // Every dock known to KDDW must be part of the manifest. This is the
    // preflight that a raw LayoutSaver blob lacks: unknown ids otherwise get
    // silently accepted/floated by KDDW 2.5.1.
    const QJsonArray allDocks = layout.value("allDockWidgets").toArray();
    QSet<QString> savedNames;
    for (const auto &value : allDocks) {
        const QString name = value.toObject().value("uniqueName").toString();
        if (!manifest.contains(name))
            return fail(QStringLiteral("unknown dock id '%1' in saved layout").arg(name));
        if (savedNames.contains(name))
            return fail(QStringLiteral("duplicate dock id '%1' in saved layout").arg(name));
        savedNames.insert(name);
    }
    if (savedNames != manifest)
        return fail(QStringLiteral("saved layout dock set (%1) does not match the panel manifest (%2)")
                        .arg(QStringList(savedNames.begin(), savedNames.end()).join(','),
                             panelNames().join(',')));

    const QJsonArray closed = layout.value("closedDockWidgets").toArray();
    for (const auto &value : closed) {
        const QString name = value.toString();
        if (!manifest.contains(name))
            return fail(QStringLiteral("unknown closed dock id '%1'").arg(name));
    }

    const auto checkFrames = [&](const QJsonObject &multiSplitter) -> bool {
        const QJsonObject frames = multiSplitter.value("frames").toObject();
        for (auto it = frames.begin(); it != frames.end(); ++it) {
            const auto frame = it.value().toObject();
            const QJsonArray docks = frame.value("dockWidgets").toArray();
            if (docks.isEmpty())
                return fail(QStringLiteral("layout frame '%1' has no dock widgets").arg(it.key()));
            for (const auto &dockValue : docks) {
                const QString name = dockValue.toString();
                if (!manifest.contains(name))
                    return fail(QStringLiteral("unknown dock id '%1' in frame").arg(name));
            }
            const int tabIndex = frame.value("currentTabIndex").toInt(0);
            if (tabIndex < 0 || tabIndex >= docks.size())
                return fail(QStringLiteral("frame '%1' currentTabIndex %2 is out of range")
                                .arg(it.key())
                                .arg(tabIndex));
        }
        return true;
    };

    for (const auto &value : mainWindows) {
        if (!checkFrames(value.toObject().value("multiSplitterLayout").toObject()))
            return false;
    }

    const QJsonArray floating = layout.value("floatingWindows").toArray();
    for (const auto &value : floating) {
        const auto window = value.toObject();
        if (!checkFrames(window.value("multiSplitterLayout").toObject()))
            return false;
    }

    // The Ferrous manifest is canonical: all seventeen panels must be present and
    // uniquely described. Closed-by-default docks (Browser, Soundboard, TikTok
    // LIVE, TikTok LIVE Chat, Multiview, Vertical, Ferrous Link) still appear
    // with `open: false`; that is the closed-dock entry for this schema.
    const QJsonArray panels = envelope.value("workspace").toObject().value("panels").toArray();
    if (panels.size() != manifest.size())
        return fail(QStringLiteral("workspace manifest has %1 panels, expected %2")
                        .arg(panels.size())
                        .arg(manifest.size()));
    QSet<QString> manifestNames;
    for (const auto &value : panels) {
        const QString name = value.toObject().value("name").toString();
        if (!manifest.contains(name))
            return fail(QStringLiteral("workspace manifest contains unknown panel '%1'").arg(name));
        if (manifestNames.contains(name))
            return fail(QStringLiteral("workspace manifest contains duplicate panel '%1'").arg(name));
        manifestNames.insert(name);
    }
    if (manifestNames != manifest)
        return fail(QStringLiteral("workspace manifest panel set does not match the panel list"));

    return true;
}

bool DockLayoutController::snapshotCurrent(QByteArray *bytes) const
{
    KDDockWidgets::LayoutSaver saver;
    *bytes = saver.serializeLayout();
    return !bytes->isEmpty();
}

bool DockLayoutController::verifyManifestState(const QJsonObject &workspace, QString *error) const
{
    const auto fail = [error](const QString &message) {
        if (error)
            *error = message;
        return false;
    };

    auto *registry = KDDockWidgets::DockRegistry::self();
    const QJsonArray panels = workspace.value("panels").toArray();
    int expectedOpen = 0;
    int expectedFloating = 0;
    for (const auto &value : panels) {
        const auto panel = value.toObject();
        const QString name = panel.value("name").toString();
        auto *dock = registry->dockByName(name);
        if (!dock)
            return fail(QStringLiteral("panel '%1' was not created").arg(name));
        if (dock->isOpen() != panel.value("open").toBool(true))
            return fail(QStringLiteral("panel '%1' open=%2, expected %3")
                            .arg(name)
                            .arg(dock->isOpen())
                            .arg(panel.value("open").toBool(true)));
        const bool expectedFloat = panel.value("open").toBool(true)
            && panel.value("floating").toBool();
        if (dock->isOpen() && dock->isFloating() != expectedFloat)
            return fail(QStringLiteral("panel '%1' floating=%2, expected %3")
                            .arg(name)
                            .arg(dock->isFloating())
                            .arg(expectedFloat));
        if (panel.value("open").toBool(true))
            ++expectedOpen;
        if (expectedFloat)
            ++expectedFloating;
    }

    int actualOpen = 0;
    int actualFloating = 0;
    for (const QString &name : panelNames()) {
        auto *dock = registry->dockByName(name);
        if (dock && dock->isOpen())
            ++actualOpen;
        if (dock && dock->isOpen() && dock->isFloating())
            ++actualFloating;
    }
    if (actualOpen != expectedOpen)
        return fail(QStringLiteral("open panel count %1, expected %2")
                        .arg(actualOpen)
                        .arg(expectedOpen));
    if (actualFloating != expectedFloating)
        return fail(QStringLiteral("floating panel count %1, expected %2")
                        .arg(actualFloating)
                        .arg(expectedFloating));

    // Do not require tab order here: KDDW 2.5.1's Qt Quick TabBar cannot
    // reorder tabs, and LayoutSaver does not reliably round-trip visual order.
    // We do require that tab groups keep the same membership.
    const QJsonArray savedGroups = workspace.value("groups").toArray();
    for (const auto &value : savedGroups) {
        const auto saved = value.toObject();
        const QJsonArray savedDocks = saved.value("docks").toArray();
        if (savedDocks.size() < 2)
            continue;
        QSet<QString> wanted;
        for (const auto &dock : savedDocks)
            wanted.insert(dock.toString());
        bool found = false;
        for (auto *group : registry->groups()) {
            QSet<QString> current;
            for (auto *dock : group->dockWidgets())
                current.insert(dock->uniqueName());
            if (current == wanted) {
                found = true;
                break;
            }
        }
        if (!found)
            return fail(QStringLiteral("tab group {%1} was not restored")
                            .arg(QStringList(wanted.begin(), wanted.end()).join(',')));
    }

    return true;
}

bool DockLayoutController::applyDefault(QString *error)
{
    if (m_defaultLayout.isEmpty()) {
        if (error)
            *error = QStringLiteral("default layout was not captured");
        return false;
    }
    const KDDockWidgets::RestoreOptions options =
        KDDockWidgets::RestoreOptions(KDDockWidgets::RestoreOption_RelativeToMainWindow)
        | KDDockWidgets::RestoreOption_CloseUnknownDockWidgets;
    KDDockWidgets::LayoutSaver saver(options);
    if (!saver.restoreLayout(m_defaultLayout)) {
        if (error)
            *error = QStringLiteral("LayoutSaver refused the default layout");
        return false;
    }
    return true;
}

bool DockLayoutController::save()
{
    if (m_storagePath.isEmpty()) {
        setStatus(QStringLiteral("save failed"), QStringLiteral("no storage path"));
        return false;
    }
    return saveTo(m_storagePath);
}

bool DockLayoutController::saveTo(const QString &path)
{
    const QString dir = QFileInfo(path).absolutePath();
    if (!QDir().mkpath(dir)) {
        setStatus(QStringLiteral("save failed"),
                  QStringLiteral("cannot create %1").arg(QDir::toNativeSeparators(dir)));
        return false;
    }

    // Read the previous version counter if this is an existing envelope.
    if (!path.isEmpty() && QFileInfo::exists(path)) {
        QFile previous(path);
        if (previous.open(QIODevice::ReadOnly)) {
            const auto doc = QJsonDocument::fromJson(previous.readAll());
            const int version = doc.object().value("layoutVersion").toInt(0);
            if (version > m_layoutVersion)
                m_layoutVersion = version;
        }
    }
    ++m_layoutVersion;

    const QJsonObject envelope = buildEnvelope();
    {
        // An empty workspace is never a user choice worth keeping: it means every dock was closed when
        // the app shut down (a test run, a crash mid-teardown). Overwriting the last good layout with it
        // is how a launch ends up with no docks at all.
        const QJsonObject workspace = envelope.value(QStringLiteral("workspace")).toObject();
        if (workspace.value(QStringLiteral("openCount")).toInt(0) == 0
                && workspace.value(QStringLiteral("floatingCount")).toInt(0) == 0) {
            setStatus(QStringLiteral("save skipped"),
                      QStringLiteral("no open panels; keeping the previous layout"));
            qWarning().noquote() << "[layout] save skipped: no open panels (file left as it was)";
            return false;
        }
    }
    const QByteArray bytes = QJsonDocument(envelope).toJson(QJsonDocument::Indented);

    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly)) {
        setStatus(QStringLiteral("save failed"),
                  QStringLiteral("cannot open %1").arg(QDir::toNativeSeparators(path)));
        return false;
    }
    if (file.write(bytes) != bytes.size() || !file.commit()) {
        setStatus(QStringLiteral("save failed"),
                  QStringLiteral("atomic write failed for %1")
                      .arg(QDir::toNativeSeparators(path)));
        return false;
    }

    if (m_storagePath != path) {
        m_storagePath = path;
        emit storagePathChanged();
    }
    emit availableChanged();
    emit layoutVersionChanged();
    setStatus(QStringLiteral("saved %1 layout v%2")
                  .arg(QFileInfo(path).fileName())
                  .arg(m_layoutVersion));
    qInfo().noquote() << "[layout] saved" << QDir::toNativeSeparators(path) << bytes.size()
                      << "bytes, version" << m_layoutVersion;
    return true;
}

bool DockLayoutController::restore()
{
    if (m_storagePath.isEmpty()) {
        setStatus(QStringLiteral("no saved layout"));
        return false;
    }
    return restoreFrom(m_storagePath);
}

bool DockLayoutController::restoreOnStartup()
{
    // Restoring before captureDefault() would latch m_restoreAttempted with an empty m_defaultLayout,
    // leaving applyDefault() with nothing to fall back to while a non-transactional LayoutSaver pass
    // may already have closed every dock.
    if (m_defaultLayout.isEmpty()) {
        setStatus(QStringLiteral("restore deferred"),
                  QStringLiteral("default layout was not captured yet"));
        qWarning().noquote()
            << "[layout] restoreOnStartup() before captureDefault(); live layout kept";
        return false;
    }
    if (m_restoreAttempted)
        return true;
    m_restoreAttempted = true;

    if (!available()) {
        setStatus(QStringLiteral("default layout (no saved layout)"));
        qInfo().noquote() << "[layout] no saved layout at"
                          << QDir::toNativeSeparators(m_storagePath)
                          << "- keeping the default";
        return false;
    }
    return restoreFrom(m_storagePath);
}

bool DockLayoutController::restoreFrom(const QString &path)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        setStatus(QStringLiteral("restore failed"),
                  QStringLiteral("cannot open %1").arg(QDir::toNativeSeparators(path)));
        return false;
    }
    QJsonParseError parseError {};
    const auto doc = QJsonDocument::fromJson(file.readAll(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !doc.isObject()) {
        setStatus(QStringLiteral("restore refused"),
                  QStringLiteral("invalid JSON: %1").arg(parseError.errorString()));
        return false;
    }
    const QJsonObject envelope = doc.object();
    QString error;
    if (!validateEnvelope(envelope, &error)) {
        setStatus(QStringLiteral("restore refused"), error);
        qWarning().noquote() << "[layout] refused" << QDir::toNativeSeparators(path) << "-"
                             << error;
        return false;
    }

    {
        const QJsonObject ws = envelope.value(QStringLiteral("workspace")).toObject();
        if (ws.value(QStringLiteral("openCount")).toInt(0) == 0
                && ws.value(QStringLiteral("floatingCount")).toInt(0) == 0) {
            setStatus(QStringLiteral("restore refused"),
                      QStringLiteral("saved layout has no open panels; using the default"));
            qWarning().noquote() << "[layout] refused: saved layout has no open panels";
            return false;
        }
    }

    QByteArray recovery;
    const bool haveRecovery = snapshotCurrent(&recovery);
    const QJsonObject workspace = envelope.value("workspace").toObject();
    const QByteArray layoutBytes =
        QJsonDocument(envelope.value("layout").toObject()).toJson(QJsonDocument::Compact);

    const KDDockWidgets::RestoreOptions options =
        KDDockWidgets::RestoreOptions(KDDockWidgets::RestoreOption_RelativeToMainWindow)
        | KDDockWidgets::RestoreOption_CloseUnknownDockWidgets;
    KDDockWidgets::LayoutSaver saver(options);
    const bool restored = saver.restoreLayout(layoutBytes);

    QString verifyError;
    const bool verified = restored && verifyManifestState(workspace, &verifyError);
    if (!verified) {
        QString reason = restored ? verifyError
                                  : QStringLiteral("LayoutSaver::restoreLayout() returned false");
        QString rollbackError;
        bool rollbackOk = false;
        if (haveRecovery) {
            KDDockWidgets::LayoutSaver rollback(options);
            rollbackOk = rollback.restoreLayout(recovery);
        }
        if (!rollbackOk) {
            QString defaultError;
            const bool defaultOk = applyDefault(&defaultError);
            if (!defaultOk) {
                setStatus(QStringLiteral("restore failed; default unavailable"),
                          QStringLiteral("%1; rollback: %2; default: %3")
                              .arg(reason, rollbackError.isEmpty()
                                               ? QStringLiteral("failed")
                                               : rollbackError,
                                   defaultError));
                return false;
            }
            setStatus(QStringLiteral("restore failed; default layout applied"), reason);
        } else {
            setStatus(QStringLiteral("restore failed; previous layout restored"), reason);
        }
        qWarning().noquote() << "[layout] restore rejected:" << reason
                             << "rollback=" << rollbackOk;
        return false;
    }

    const int version = envelope.value("layoutVersion").toInt(0);
    if (version != m_layoutVersion) {
        m_layoutVersion = version;
        emit layoutVersionChanged();
    }
    // A layout saved on a bigger monitor can restore a floating dock off the
    // current work area. Clamp after the restore so the dock is always reachable.
    const int clamped = clampFloatingToScreens();
    if (clamped > 0)
        qInfo().noquote() << "[layout] clamped" << clamped
                          << "floating window(s) into the work area";
    setStatus(QStringLiteral("restored layout v%1").arg(m_layoutVersion));
    qInfo().noquote() << "[layout] restored" << QDir::toNativeSeparators(path)
                      << "version" << m_layoutVersion;
    return true;
}

void DockLayoutController::captureDefault()
{
    QString ignored;
    if (snapshotCurrent(&m_defaultLayout))
        qInfo().noquote() << "[layout] captured default layout"
                          << m_defaultLayout.size() << "bytes";
    else
        qWarning() << "[layout] failed to capture the default layout";
}

bool DockLayoutController::resetToDefault()
{
    QString error;
    if (!applyDefault(&error)) {
        setStatus(QStringLiteral("reset failed"), error);
        return false;
    }
    setStatus(QStringLiteral("default layout applied"));
    qInfo().noquote() << "[layout] reset to default";
    return true;
}

namespace {

void appendGroupExpectations(const PlanNode &node, QJsonArray *groups)
{
    if (node.kind == PlanNode::Kind::Tabs) {
        if (node.tabs.size() >= 2)
            groups->append(QJsonObject { { "docks", QJsonArray::fromStringList(node.tabs) } });
        return;
    }
    for (const PlanNode &child : node.children)
        appendGroupExpectations(child, groups);
}

} // namespace

bool DockLayoutController::applyPlanJson(const QString &planJson)
{
    const auto publish = [this](bool ok, const QJsonObject &report) {
        m_planReport = QString::fromUtf8(QJsonDocument(report).toJson(QJsonDocument::Compact));
        m_planApplied = ok;
        emit planStatusChanged();
        return ok;
    };

    PlanDocument plan;
    QString error;
    QJsonParseError parseError {};
    const QJsonDocument document = QJsonDocument::fromJson(planJson.toUtf8(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        const QString reason = parseError.error != QJsonParseError::NoError
            ? parseError.errorString()
            : QStringLiteral("the layout plan is not a JSON object");
        setStatus(QStringLiteral("classic layout not applied"), reason);
        qWarning().noquote() << "[layout] plan refused:" << reason;
        return publish(false, QJsonObject { { "ok", false },
                                            { "applied", false },
                                            { "refused", true },
                                            { "reason", reason } });
    }
    if (!parsePlanDocument(document.object(), &plan, &error)) {
        setStatus(QStringLiteral("classic layout not applied"), error);
        qWarning().noquote() << "[layout] plan refused:" << error;
        return publish(false, QJsonObject { { "ok", false },
                                            { "applied", false },
                                            { "refused", true },
                                            { "reason", error } });
    }

    const QStringList manifest = panelNames();
    QJsonArray placedPanels;
    QJsonArray closedPanels;
    QJsonArray panels;
    for (const QString &name : manifest) {
        const auto placement = plan.placement.constFind(name);
        const bool open = placement != plan.placement.constEnd();
        const bool floating = open && *placement == QLatin1String("floating");
        panels.append(QJsonObject { { "name", name }, { "open", open }, { "floating", floating } });
        (open ? placedPanels : closedPanels).append(name);
    }
    QJsonArray expectedGroups;
    if (plan.hasMain)
        appendGroupExpectations(plan.main, &expectedGroups);
    for (const PlanSurface &surface : plan.floating)
        appendGroupExpectations(surface.tree, &expectedGroups);
    const QJsonObject expectation { { "panels", panels }, { "groups", expectedGroups } };

    const auto report = [&](bool ok, const QString &reason, const QString &rollback) {
        QJsonArray floating;
        for (const PlanSurface &surface : plan.floating) {
            QStringList ids;
            collectIds(surface.tree, &ids);
            QJsonObject row { { "docks", QJsonArray::fromStringList(ids) } };
            if (!surface.rect.isNull()) {
                row["rect"] = QJsonObject { { "x", surface.rect.x() },
                                            { "y", surface.rect.y() },
                                            { "width", surface.rect.width() },
                                            { "height", surface.rect.height() } };
            }
            auto *dock = ids.isEmpty() ? nullptr
                                       : KDDockWidgets::DockRegistry::self()->dockByName(ids.constFirst());
            if (dock && dock->isOpen() && dock->isFloating() && dock->floatingWindow()
                && dock->floatingWindow()->view()) {
                const QRect actual = dock->floatingWindow()->view()->geometry();
                row["actual"] = QJsonObject { { "x", actual.x() },
                                              { "y", actual.y() },
                                              { "width", actual.width() },
                                              { "height", actual.height() } };
            }
            floating.append(row);
        }
        return QJsonObject {
            { "ok", ok },
            { "applied", ok },
            { "refused", false },
            { "reason", reason },
            { "rollback", rollback },
            { "simpleMode", plan.simpleMode },
            { "counts",
              QJsonObject { { "placed", plan.openCount },
                            { "groups", plan.tabGroups },
                            { "floating", plan.floating.size() },
                            { "closed", manifest.size() - plan.openCount } } },
            { "panels", placedPanels },
            { "closed", closedPanels },
            { "floating", floating },
            { "notCarried", QJsonArray::fromStringList(plan.notCarried) },
            { "warnings", QJsonArray::fromStringList(plan.warnings) },
        };
    };

    // Snapshot before the first mutation: the transaction's only recovery
    // point (LayoutSaver is not transactional, the shell rolls back itself).
    QByteArray recovery;
    if (!snapshotCurrent(&recovery)) {
        const QString reason = QStringLiteral("the current layout could not be snapshotted");
        setStatus(QStringLiteral("classic layout not applied"), reason);
        return publish(false, report(false, reason, QString()));
    }

    auto *registry = KDDockWidgets::DockRegistry::self();
    for (const QString &name : manifest) {
        if (auto *dock = registry->dockByName(name)) {
            if (dock->isOpen())
                dock->forceClose();
        }
    }

    PlanBuilder builder;
    builder.main = registry->mainWindowByName(QString::fromLatin1(kMainWindowName));
    if (!builder.main) {
        builder.error = QStringLiteral("the KDDW main window '%1' is not registered")
                            .arg(QString::fromLatin1(kMainWindowName));
    }
    QSize canvas;
    if (builder.main && builder.main->view())
        canvas = builder.main->view()->size();
    if (canvas.width() < 240 || canvas.height() < 200)
        canvas = QSize(1400, 760);

    QString rootRep;
    if (builder.error.isEmpty() && plan.hasMain)
        rootRep = builder.place(plan.main, KDDockWidgets::Location_OnLeft, nullptr, canvas);

    for (const PlanSurface &surface : plan.floating) {
        if (!builder.error.isEmpty())
            break;
        QStringList ids;
        collectIds(surface.tree, &ids);
        if (ids.isEmpty())
            continue;
        auto *first = builder.dock(ids.constFirst());
        if (!first) {
            builder.error = QStringLiteral("floating panel '%1' was not created")
                                .arg(ids.constFirst());
            break;
        }
        // open() restores the remembered docked place; setFloating() then
        // detaches it into its own native window so the surface's own tree can
        // be built inside it.
        first->open();
        first->setFloating(true);
        if (!first->isFloating()) {
            builder.error = QStringLiteral("panel '%1' could not be floated").arg(ids.constFirst());
            break;
        }
        builder.host = first;
        builder.prefilled = ids.constFirst();
        const QSize box = surface.rect.isNull() ? surface.defaultSize : surface.rect.size();
        builder.place(surface.tree, KDDockWidgets::Location_OnLeft, nullptr, box);
        builder.host = nullptr;
        builder.prefilled.clear();
        if (!builder.error.isEmpty())
            break;
        QScreen *screen = rootWindow() ? rootWindow()->screen() : QGuiApplication::primaryScreen();
        const QRect points = surface.rect.isNull()
            ? QRect(canvas.width() - box.width() - 40, 90, box.width(), box.height())
            : surface.rect;
        first->setFloatingGeometry(floatingGeometryInLogicalPixels(points, screen));
    }

    // Panels the plan left out keep a hidden tab slot in the root group. That
    // gives View -> panel a real docked place to reopen into (KDDW records a
    // placeholder, not a group member, so the manifest check is unaffected) and
    // a valid remembered location instead of a bare floating window.
    if (!rootRep.isEmpty() && builder.error.isEmpty()) {
        if (auto *anchor = registry->dockByName(rootRep)) {
            for (const QString &name : manifest) {
                if (plan.placement.contains(name))
                    continue;
                if (auto *dock = registry->dockByName(name)) {
                    builder.main->addDockWidget(
                        dock, KDDockWidgets::Location_OnLeft, anchor,
                        KDDockWidgets::InitialOption(
                            KDDockWidgets::InitialVisibilityOption::StartHidden));
                }
            }
        }
    }

    for (const QString &id : builder.activeDocks) {
        if (auto *dock = registry->dockByName(id))
            dock->setAsCurrentTab();
    }

    QString verifyError;
    const bool verified =
        builder.error.isEmpty() && verifyManifestState(expectation, &verifyError);
    if (!verified) {
        const QString reason =
            builder.error.isEmpty() ? verifyError : builder.error;
        const KDDockWidgets::RestoreOptions options =
            KDDockWidgets::RestoreOptions(KDDockWidgets::RestoreOption_RelativeToMainWindow)
            | KDDockWidgets::RestoreOption_CloseUnknownDockWidgets;
        QString rollbackText;
        bool rollbackOk = false;
        if (!recovery.isEmpty()) {
            KDDockWidgets::LayoutSaver rollback(options);
            rollbackOk = rollback.restoreLayout(recovery);
        }
        if (!rollbackOk) {
            QString defaultError;
            const bool defaultOk = applyDefault(&defaultError);
            rollbackText = defaultOk
                ? QStringLiteral("previous layout lost; the startup default was re-applied")
                : QStringLiteral("rollback and default both failed: %1").arg(defaultError);
        } else {
            rollbackText = QStringLiteral("previous layout restored");
        }
        setStatus(rollbackOk ? QStringLiteral("classic layout not applied; previous layout "
                                              "restored")
                             : QStringLiteral("classic layout not applied; rollback incomplete"),
                  reason);
        qWarning().noquote() << "[layout] classic apply rejected:" << reason
                             << "| rollback:" << rollbackText;
        return publish(false, report(false, reason, rollbackText));
    }

    m_layoutVersion += 1;   // the workspace changed; the next save records it
    emit layoutVersionChanged();
    setStatus(QStringLiteral("classic layout applied: %1 panel(s), %2 tab group(s), %3 "
                             "floating, %4 closed")
                  .arg(plan.openCount)
                  .arg(plan.tabGroups)
                  .arg(plan.floating.size())
                  .arg(manifest.size() - plan.openCount));
    qInfo().noquote() << "[layout] classic layout applied | panels:" << plan.openCount
                      << "| groups:" << plan.tabGroups << "| floating:"
                      << plan.floating.size()
                      << "| closed:" << manifest.size() - plan.openCount
                      << "| not carried:" << plan.notCarried.size();
    return publish(true, report(true, QString(), QString()));
}

bool DockLayoutController::tabPanel(const QString &dockName, const QString &intoName)
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    auto *dock = registry->dockByName(dockName);
    auto *into = registry->dockByName(intoName);
    if (!dock || !into) {
        setStatus(QStringLiteral("tab failed"),
                  QStringLiteral("unknown panel '%1' or '%2'")
                      .arg(dockName, intoName));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    if (dock->isFloating())
        dock->setFloating(false);
    into->addDockWidgetAsTab(dock);
    return dock->isTabbed();
}

bool DockLayoutController::floatPanel(const QString &name, int width, int height)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock) {
        setStatus(QStringLiteral("float failed"),
                  QStringLiteral("unknown panel '%1'").arg(name));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    if (!dock->isFloating()) {
        if (!dock->setFloating(true))
            return false;
        QQuickWindow *root = rootWindow();
        QScreen *screen = root ? root->screen() : QGuiApplication::primaryScreen();
        const QRect available = screen ? screen->availableGeometry() : QRect(0, 0, 1600, 900);
        const QRect rootGeo = root ? root->geometry() : available;
        QRect geo(rootGeo.right() + 40, rootGeo.top() + 90, width, height);
        if (!available.contains(geo)) {
            geo.moveRight(available.right() - 20);
            geo.moveTop(available.top() + 90);
            if (!available.contains(geo)) {
                geo.moveLeft(available.left() + 20);
                geo.moveTop(available.top() + 20);
            }
        }
        dock->setFloatingGeometry(geo);
    }
    // Also covers a dock that was already floating (its rect may predate a
    // monitor/DPI change).
    clampFloatingToScreens();
    return dock->isFloating();
}

bool DockLayoutController::isFloatingDockWindow(const QWindow *window) const
{
    if (!window || !window->isVisible() || window == rootWindow())
        return false;
    if (!qobject_cast<QQuickWindow *>(const_cast<QWindow *>(window)))
        return false;
    const QString title = window->title();
    if (title.isEmpty())
        return false;
    for (const QString &name : panelNames()) {
        if (title.contains(dockTitle(name), Qt::CaseInsensitive))
            return true;
    }
    return false;
}

int DockLayoutController::clampFloatingToScreens()
{
    constexpr int kMargin = 8;
    int changed = 0;
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        if (!isFloatingDockWindow(window))
            continue;
        QScreen *screen = window->screen();
        if (!screen)
            screen = QGuiApplication::primaryScreen();
        if (!screen)
            continue;
        const QRect available = screen->availableGeometry();
        const QRect geo = window->geometry();
        QRect clamped = geo;
        clamped.setWidth(qMin(geo.width(), qMax(240, available.width() - kMargin * 2)));
        clamped.setHeight(qMin(geo.height(), qMax(160, available.height() - kMargin * 2)));
        if (clamped.left() < available.left() + kMargin)
            clamped.moveLeft(available.left() + kMargin);
        if (clamped.right() > available.right() - kMargin)
            clamped.moveRight(available.right() - kMargin);
        if (clamped.top() < available.top() + kMargin)
            clamped.moveTop(available.top() + kMargin);
        if (clamped.bottom() > available.bottom() - kMargin)
            clamped.moveBottom(available.bottom() - kMargin);
        if (clamped == geo)
            continue;
        window->setGeometry(clamped);
        ++changed;
        qInfo().noquote() << "[layout] clamped floating window" << window->title()
                          << QStringLiteral("%1x%2+%3+%4 -> %5x%6+%7+%8")
                                 .arg(geo.width()).arg(geo.height())
                                 .arg(geo.x()).arg(geo.y())
                                 .arg(clamped.width()).arg(clamped.height())
                                 .arg(clamped.x()).arg(clamped.y())
                          << "| work area" << QStringLiteral("%1x%2+%3+%4")
                                 .arg(available.width()).arg(available.height())
                                 .arg(available.x()).arg(available.y());
    }
    return changed;
}

QString DockLayoutController::floatingBoundsReport() const
{
    QStringList parts;
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        if (!isFloatingDockWindow(window))
            continue;
        const QScreen *screen = window->screen() ? window->screen()
                                                 : QGuiApplication::primaryScreen();
        const QRect available = screen ? screen->availableGeometry() : QRect();
        const QRect geo = window->geometry();
        parts << QStringLiteral("%1 %2x%3+%4+%5 %6")
                     .arg(window->title())
                     .arg(geo.width()).arg(geo.height())
                     .arg(geo.x()).arg(geo.y())
                     .arg(available.contains(geo) ? QStringLiteral("inside")
                                                  : QStringLiteral("outside"));
    }
    return parts.join(QStringLiteral(" | "));
}

bool DockLayoutController::dockPanel(const QString &name)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock) {
        setStatus(QStringLiteral("dock failed"),
                  QStringLiteral("unknown panel '%1'").arg(name));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    if (dock->isFloating() && !dock->setFloating(false))
        return false;
    return !dock->isFloating();
}

bool DockLayoutController::closePanel(const QString &name)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock) {
        setStatus(QStringLiteral("close failed"),
                  QStringLiteral("unknown panel '%1'").arg(name));
        return false;
    }
    if (dock->isOpen())
        dock->close();
    qInfo().noquote() << "[layout] closed panel" << name << "| open:" << dock->isOpen();
    return !dock->isOpen();
}
bool DockLayoutController::activatePanel(const QString &name)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock) {
        setStatus(QStringLiteral("activate failed"),
                  QStringLiteral("unknown panel '%1'").arg(name));
        return false;
    }
    if (!dock->isOpen())
        dock->open();
    for (auto *group : KDDockWidgets::DockRegistry::self()->groups()) {
        const auto docks = group->dockWidgets();
        for (int index = 0; index < docks.size(); ++index) {
            if (docks.at(index) != dock)
                continue;
            group->setCurrentTabIndex(index);
            group->setCurrentDockWidget(dock);
            m_lastActivated = name;
            emit lastActivatedChanged();
            qInfo().noquote() << "[layout] activated panel" << name << "tab" << index
                              << "group current" << group->currentIndex();
            return dock->isCurrentTab();
        }
    }
    return false;
}

bool DockLayoutController::resizeFloating(const QString &name, int width, int height)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock || !dock->isOpen() || !dock->isFloating()) {
        setStatus(QStringLiteral("resize failed"),
                  QStringLiteral("panel '%1' is not floating").arg(name));
        return false;
    }
    QQuickWindow *fallback = nullptr;
    const QString title = dockTitle(name);
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        auto *quick = qobject_cast<QQuickWindow *>(window);
        if (!quick || window == rootWindow() || !window->isVisible())
            continue;
        if (!fallback)
            fallback = quick;
        if (window->title().contains(title, Qt::CaseInsensitive)) {
            window->resize(width, height);
            qInfo().noquote() << "[layout] resized floating" << name
                              << QStringLiteral("%1x%2").arg(width).arg(height);
            return true;
        }
    }
    if (fallback) {
        fallback->resize(width, height);
        qInfo().noquote() << "[layout] resized floating" << name
                          << QStringLiteral("%1x%2 (title fallback)").arg(width).arg(height);
        return true;
    }
    return false;
}

int DockLayoutController::panelWidth(const QString &name) const
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock || dock->isFloating())
        return 0;
    return dock->sizeInLayout().width();
}

int DockLayoutController::panelHeight(const QString &name) const
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock || dock->isFloating())
        return 0;
    return dock->sizeInLayout().height();
}

bool DockLayoutController::resizePanel(const QString &name, int left, int top, int right,
                                       int bottom)
{
    auto *dock = KDDockWidgets::DockRegistry::self()->dockByName(name);
    if (!dock || dock->isFloating()) {
        setStatus(QStringLiteral("resize failed"),
                  QStringLiteral("panel '%1' is not docked").arg(name));
        return false;
    }
    const auto before = dock->sizeInLayout();
    dock->resizeInLayout(left, top, right, bottom);
    const auto after = dock->sizeInLayout();
    qInfo().noquote() << "[layout] resize" << name
                      << QStringLiteral("%1x%2 -> %3x%4")
                             .arg(before.width()).arg(before.height())
                             .arg(after.width()).arg(after.height());
    return true;
}

QString DockLayoutController::layoutSummary() const
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    int present = 0;
    for (const QString &name : panelNames()) {
        if (registry->dockByName(name))
            ++present;
    }
    return QStringLiteral("panels=%1/%2 groups=%3 floating=%4")
        .arg(present)
        .arg(panelNames().size())
        .arg(registry->groups().size())
        .arg(registry->floatingWindows().size());
}

QString DockLayoutController::panelReport() const
{
    auto *registry = KDDockWidgets::DockRegistry::self();
    QJsonArray panels;
    for (const QString &name : panelNames()) {
        auto *dock = registry->dockByName(name);
        if (!dock) {
            panels.append(QJsonObject { { "name", name }, { "missing", true } });
            continue;
        }
        QJsonArray groupDocks;
        for (auto *group : registry->groups()) {
            bool contains = false;
            for (auto *other : group->dockWidgets()) {
                if (other == dock) {
                    contains = true;
                    break;
                }
            }
            if (!contains)
                continue;
            for (auto *other : group->dockWidgets())
                groupDocks.append(other->uniqueName());
            break;
        }
        QJsonObject row {
            { "name", name },
            { "title", dock->title() },
            { "open", dock->isOpen() },
            { "floating", dock->isOpen() && dock->isFloating() },
            { "tabbed", dock->isTabbed() },
            { "tabIndex", dock->tabIndex() },
            { "tabGroup", groupDocks },
        };
        // Floating geometry is reported for the migration/verify asserts
        // (device-independent pixels). Additive: older readers ignore it.
        if (dock->isOpen() && dock->isFloating() && dock->floatingWindow()
            && dock->floatingWindow()->view()) {
            const QRect rect = dock->floatingWindow()->view()->geometry();
            row["floatingRect"] = QJsonObject { { "x", rect.x() },
                                                { "y", rect.y() },
                                                { "width", rect.width() },
                                                { "height", rect.height() } };
        }
        panels.append(row);
    }

    QJsonArray groups;
    for (auto *group : registry->groups()) {
        QJsonArray docks;
        for (auto *dock : group->dockWidgets())
            docks.append(dock->uniqueName());
        if (docks.isEmpty())
            continue;   // a torn-down group left in the registry
        groups.append(QJsonObject {
            { "docks", docks },
            { "currentIndex", group->currentIndex() },
        });
    }

    QJsonObject report {
        { "panels", panels },
        { "groups", groups },
        { "floatingWindows", registry->floatingWindows().size() },
        { "layoutVersion", m_layoutVersion },
        { "storagePath", m_storagePath },
        { "status", m_statusText },
        { "error", m_lastError },
    };
    return QString::fromUtf8(QJsonDocument(report).toJson(QJsonDocument::Compact));
}

bool DockLayoutController::captureRoot(const QString &file)
{
    QQuickWindow *root = rootWindow();
    if (!root)
        return false;
    const QString path = QFileInfo(file).isAbsolute()
        ? file
        : QDir(m_storagePath.isEmpty() ? QDir::currentPath()
                                       : QFileInfo(m_storagePath).absolutePath())
              .filePath(file);
    QDir().mkpath(QFileInfo(path).absolutePath());
    const QImage image = root->grabWindow();
    const bool ok = image.save(path);
    qInfo().noquote() << "[layout] capture root" << (ok ? "ok" : "failed")
                      << QDir::toNativeSeparators(path) << image.size();
    return ok;
}

bool DockLayoutController::captureFloating(const QString &file)
{
    QQuickWindow *root = rootWindow();
    const QString base = QFileInfo(file).isAbsolute()
        ? file
        : QDir(m_storagePath.isEmpty() ? QDir::currentPath()
                                       : QFileInfo(m_storagePath).absolutePath())
              .filePath(file);
    QDir().mkpath(QFileInfo(base).absolutePath());

    const QString suffix = QFileInfo(base).suffix();
    const QString stem = suffix.isEmpty() ? base
                                          : base.left(base.size() - suffix.size() - 1);
    int index = 0;
    bool any = false;
    for (QWindow *window : QGuiApplication::topLevelWindows()) {
        auto *quick = qobject_cast<QQuickWindow *>(window);
        if (!quick || window == root || !window->isVisible() || window->title().isEmpty())
            continue;
        const QString path = index == 0
            ? base
            : QStringLiteral("%1-%2.%3").arg(stem).arg(index + 1).arg(suffix);
        const QImage image = quick->grabWindow();
        const bool ok = image.save(path);
        any = any || ok;
        qInfo().noquote() << "[layout] capture floating" << (ok ? "ok" : "failed")
                          << QDir::toNativeSeparators(path) << image.size()
                          << "window" << window->title();
        ++index;
    }
    if (!any)
        qWarning() << "[layout] no visible floating window to capture";
    return any;
}

bool DockLayoutController::captureDesktop(const QString &file)
{
    QQuickWindow *root = rootWindow();
    QScreen *screen = root ? root->screen() : QGuiApplication::primaryScreen();
    if (!screen)
        return false;
    const QString path = QFileInfo(file).isAbsolute()
        ? file
        : QDir(m_storagePath.isEmpty() ? QDir::currentPath()
                                       : QFileInfo(m_storagePath).absolutePath())
              .filePath(file);
    QDir().mkpath(QFileInfo(path).absolutePath());
    const QPixmap pixmap = screen->grabWindow(0);
    const bool ok = pixmap.save(path);
    qInfo().noquote() << "[layout] capture desktop" << (ok ? "ok" : "failed")
                      << QDir::toNativeSeparators(path) << pixmap.size();
    return ok;
}
