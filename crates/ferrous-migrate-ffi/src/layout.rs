//! The egui dock layout (RON of `egui_stack::DockState<Dock>`) → `ferrous.layout.plan/1`.
//!
//! The plan is neutral: docks open or closed, tab groups, split shares, floating rectangles and the
//! simple-mode flag, all keyed by stable dock ids. Building the KDDockWidgets layout from it is the
//! shell's job (the plan says *what* the user had, not how KDDW stores it).
//!
//! Mapping (egui dock id → KDDW panel id → QML component; `docs/QT-UI-INVENTORY.md` §1 says to use
//! the egui ids as the panel ids):
//!
//! | egui id | panel id | QML | title |
//! | --- | --- | --- | --- |
//! | `preview` | `preview` | `PreviewDock` | Preview |
//! | `vertical` | `vertical` | `VerticalCanvasDock` | Vertical Canvas |
//! | `scenes` | `scenes` | `ScenesDock` | Scenes |
//! | `sources` | `sources` | `SourcesDock` | Sources |
//! | `controls` | `controls` | `ControlsDock` | Controls |
//! | `mixer` | `mixer` | `MixerDock` | Audio Mixer |
//! | `properties` | `properties` | `PropertiesDock` | Properties |
//! | `stats` | `stats` | `StatsDock` | Stats |
//! | `performance` | `performance` | `PerformanceDock` | Performance Monitor |
//! | `tiktok` | `tiktok` | `TikTokDock` | TikTok LIVE |
//! | `tiktok-chat` | `tiktok-chat` | `TikTokChatDock` | TikTok LIVE Chat |
//! | `soundboard` | `soundboard` | `SoundboardDock` | Soundboard |
//! | `Custom(n)` | `custom-n` | `BrowserDock` | the custom dock's name |

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use crate::ron::{self, Rv};

pub struct DockInfo {
    pub egui: &'static str,
    pub panel: &'static str,
    pub variant: &'static str,
    pub title: &'static str,
    pub qml: &'static str,
    pub wide: bool,
}

/// In `app/src/layout.rs::ALL` order.
pub const DOCKS: [DockInfo; 12] = [
    d("preview", "Preview", "Preview", "PreviewDock", false),
    d(
        "vertical",
        "Vertical",
        "Vertical Canvas",
        "VerticalCanvasDock",
        true,
    ),
    d("scenes", "Scenes", "Scenes", "ScenesDock", false),
    d("sources", "Sources", "Sources", "SourcesDock", false),
    d("controls", "Controls", "Controls", "ControlsDock", false),
    d("mixer", "Mixer", "Audio Mixer", "MixerDock", false),
    d(
        "properties",
        "Properties",
        "Properties",
        "PropertiesDock",
        false,
    ),
    d("stats", "Stats", "Stats", "StatsDock", true),
    d(
        "performance",
        "Performance",
        "Performance Monitor",
        "PerformanceDock",
        true,
    ),
    d("tiktok", "TikTok", "TikTok LIVE", "TikTokDock", false),
    d(
        "tiktok-chat",
        "TikTokChat",
        "TikTok LIVE Chat",
        "TikTokChatDock",
        false,
    ),
    d(
        "soundboard",
        "Soundboard",
        "Soundboard",
        "SoundboardDock",
        true,
    ),
];

const fn d(
    id: &'static str,
    variant: &'static str,
    title: &'static str,
    qml: &'static str,
    wide: bool,
) -> DockInfo {
    DockInfo {
        egui: id,
        panel: id,
        variant,
        title,
        qml,
        wide,
    }
}

/// What the shell cannot reproduce from the egui layout.
pub const LIMITS: &[&str] = &[
    "Tab order inside a group is reported in the saved order, but KDDockWidgets has no API to reorder tabs, so the shell adds tabs in that order and cannot move them afterwards.",
    "KDDockWidgets side bars (auto-hide docks) have no egui equivalent: the plan never contains one, and a group the user had collapsed (`collapsed: true`) opens normally.",
    "Split shares are fractions of the parent split; KDDockWidgets applies them as initial sizes and may adjust them to each dock's minimum size.",
    "Floating rectangles are egui points; the shell converts them to device pixels and keeps them on a connected screen.",
    "Which dock had focus, scroll offsets of tab bars and egui's cached rectangles are not carried over.",
];

fn round4(x: f64) -> f64 {
    ((if x.is_finite() { x } else { 0.0 }) * 10_000.0).round() / 10_000.0
}

/// A dock as named in a layout.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tab {
    Known(usize),
    Custom(u32),
}

impl Tab {
    fn panel(&self) -> String {
        match self {
            Tab::Known(i) => DOCKS[*i].panel.to_string(),
            Tab::Custom(n) => format!("custom-{n}"),
        }
    }
}

#[derive(Clone, Debug)]
enum N {
    Tabs {
        tabs: Vec<Tab>,
        active: usize,
        collapsed: bool,
        tab_bar_hidden: bool,
    },
    Split {
        dir: &'static str,
        kids: Vec<(f64, N)>,
    },
    Grid {
        columns: usize,
        kids: Vec<N>,
    },
}

pub struct Ctx {
    pub simple_mode: bool,
    pub layout_rev: u32,
    /// Ids of the profile's custom docks; `None` when the layout came without a profile.
    pub custom_docks: Option<Vec<u32>>,
    /// `ui.docks` (id → "Docked" | "Floating" | "Hidden"): used only when there is no layout.
    pub dock_flags: BTreeMap<String, String>,
}

struct Build<'a> {
    warnings: Vec<String>,
    ctx: &'a Ctx,
}

fn tab_of(v: &Rv, b: &mut Build) -> Option<Tab> {
    let (name, args) = v.variant()?;
    if name == "Custom" {
        let n = args.first().and_then(Rv::as_usize).map(|n| n as u32);
        return match (n, &b.ctx.custom_docks) {
            (Some(n), Some(list)) if !list.contains(&n) => {
                b.warnings.push(format!(
                    "custom dock {n} is in the saved layout but not defined in the profile; it was dropped"
                ));
                None
            }
            (Some(n), _) => Some(Tab::Custom(n)),
            (None, _) => {
                b.warnings
                    .push("a custom dock without an id was dropped".into());
                None
            }
        };
    }
    match DOCKS.iter().position(|d| d.variant == name) {
        Some(i) => Some(Tab::Known(i)),
        None => {
            b.warnings.push(format!(
                "dock \"{name}\" is not known to this version and was dropped"
            ));
            None
        }
    }
}

fn node(nodes: &[Rv], idx: usize, depth: usize, seen: &mut Vec<bool>, b: &mut Build) -> Option<N> {
    if depth > 48 || idx >= nodes.len() || seen[idx] {
        if idx < nodes.len() && seen[idx] {
            b.warnings.push(
                "the saved layout refers to the same node twice; the repeat was dropped".into(),
            );
        }
        return None;
    }
    seen[idx] = true;
    let (variant, args) = nodes[idx].variant()?;
    let body = args.first();
    let kids_of = |children: Option<&Rv>| -> Vec<usize> {
        children
            .and_then(Rv::seq)
            .map(|c| c.iter().filter_map(Rv::as_usize).collect())
            .unwrap_or_default()
    };
    match variant {
        "Leaf" => {
            let leaf = body?;
            let tabs: Vec<Tab> = leaf
                .field("tabs")
                .and_then(Rv::seq)
                .map(|t| t.iter().filter_map(|x| tab_of(x, b)).collect())
                .unwrap_or_default();
            if tabs.is_empty() {
                return None;
            }
            let active = leaf
                .field("active")
                .and_then(Rv::as_usize)
                .filter(|a| *a < tabs.len())
                .unwrap_or(0);
            Some(N::Tabs {
                active,
                collapsed: leaf
                    .field("collapsed")
                    .and_then(Rv::as_bool)
                    .unwrap_or(false),
                tab_bar_hidden: leaf
                    .field("tab_bar_hidden")
                    .and_then(Rv::as_bool)
                    .unwrap_or(false),
                tabs,
            })
        }
        "Linear" => {
            let lin = body?;
            let dir = match lin.field("dir").and_then(Rv::variant).map(|(n, _)| n) {
                Some("Vertical") => "vertical",
                _ => "horizontal",
            };
            let ids = kids_of(lin.field("children"));
            let shares: Vec<f64> = lin
                .field("shares")
                .and_then(Rv::seq)
                .map(|s| s.iter().map(|x| x.as_f64().unwrap_or(1.0)).collect())
                .unwrap_or_default();
            let mut kids = Vec::new();
            for (k, id) in ids.iter().enumerate() {
                let share = shares
                    .get(k)
                    .copied()
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .unwrap_or(1.0);
                if let Some(n) = node(nodes, *id, depth + 1, seen, b) {
                    kids.push((share, n));
                }
            }
            Some(N::Split { dir, kids })
        }
        "Grid" => {
            let grid = body?;
            let ids = kids_of(grid.field("children"));
            let kids: Vec<N> = ids
                .iter()
                .filter_map(|id| node(nodes, *id, depth + 1, seen, b))
                .collect();
            let columns = match grid.field("layout").and_then(Rv::variant) {
                Some(("Columns", a)) => a.first().and_then(Rv::as_usize).unwrap_or(1).max(1),
                _ => {
                    let n = kids.len().max(1);
                    (n as f64).sqrt().ceil() as usize
                }
            };
            Some(N::Grid { columns, kids })
        }
        // Trees saved up to egui_stack 0.23: a binary heap of splits.
        "Horizontal" | "Vertical" => {
            let split = body;
            let fraction = split
                .and_then(|s| s.field("fraction"))
                .and_then(Rv::as_f64)
                .filter(|f| f.is_finite())
                .unwrap_or(0.5)
                .clamp(0.0, 1.0);
            let mut kids = Vec::new();
            for (share, id) in [(fraction, idx * 2 + 1), (1.0 - fraction, idx * 2 + 2)] {
                if let Some(n) = node(nodes, id, depth + 1, seen, b) {
                    kids.push((share.max(0.0001), n));
                }
            }
            Some(N::Split {
                dir: if variant == "Vertical" {
                    "vertical"
                } else {
                    "horizontal"
                },
                kids,
            })
        }
        _ => None,
    }
}

/// Drops empty branches and joins single-child splits.
fn tidy(n: N) -> Option<N> {
    match n {
        N::Tabs { ref tabs, .. } if tabs.is_empty() => None,
        t @ N::Tabs { .. } => Some(t),
        N::Split { dir, kids } => {
            let mut kids: Vec<(f64, N)> = kids
                .into_iter()
                .filter_map(|(s, k)| tidy(k).map(|k| (s, k)))
                .collect();
            match kids.len() {
                0 => None,
                1 => Some(kids.remove(0).1),
                _ => Some(N::Split { dir, kids }),
            }
        }
        N::Grid { columns, kids } => {
            let mut kids: Vec<N> = kids.into_iter().filter_map(tidy).collect();
            match kids.len() {
                0 => None,
                1 => Some(kids.remove(0)),
                _ => Some(N::Grid { columns, kids }),
            }
        }
    }
}

fn remove_tab(n: N, t: &Tab) -> Option<N> {
    match n {
        N::Tabs {
            mut tabs,
            active,
            collapsed,
            tab_bar_hidden,
        } => {
            let cur = tabs.get(active).cloned();
            tabs.retain(|x| x != t);
            let active = cur
                .and_then(|c| tabs.iter().position(|x| *x == c))
                .unwrap_or(0);
            Some(N::Tabs {
                tabs,
                active,
                collapsed,
                tab_bar_hidden,
            })
        }
        N::Split { dir, kids } => Some(N::Split {
            dir,
            kids: kids
                .into_iter()
                .filter_map(|(s, k)| remove_tab(k, t).map(|k| (s, k)))
                .collect(),
        }),
        N::Grid { columns, kids } => Some(N::Grid {
            columns,
            kids: kids.into_iter().filter_map(|k| remove_tab(k, t)).collect(),
        }),
    }
}

fn collect_tabs(n: &N, out: &mut Vec<Tab>) {
    match n {
        N::Tabs { tabs, .. } => out.extend(tabs.iter().cloned()),
        N::Split { kids, .. } => kids.iter().for_each(|(_, k)| collect_tabs(k, out)),
        N::Grid { kids, .. } => kids.iter().for_each(|k| collect_tabs(k, out)),
    }
}

fn leaf(tabs: &[usize]) -> N {
    N::Tabs {
        tabs: tabs.iter().map(|i| Tab::Known(*i)).collect(),
        active: 0,
        collapsed: false,
        tab_bar_hidden: false,
    }
}

const PREVIEW: usize = 0;
const VERTICAL: usize = 1;
const SCENES: usize = 2;
const SOURCES: usize = 3;
const CONTROLS: usize = 4;
const MIXER: usize = 5;
const PROPERTIES: usize = 6;
const STATS: usize = 7;
const PERFORMANCE: usize = 8;

/// `Preset::Ferrous` / `Preset::Simple` from `app/src/layout.rs`: Scenes over Sources on the left
/// (19%), the preview in the middle, Controls over Mixer on the right (26% of the rest).
fn preset(simple: bool) -> N {
    let controls = if simple { 0.40 } else { 0.30 };
    let rest = 1.0 - 0.19;
    N::Split {
        dir: "horizontal",
        kids: vec![
            (
                0.19,
                N::Split {
                    dir: "vertical",
                    kids: vec![(0.42, leaf(&[SCENES])), (0.58, leaf(&[SOURCES]))],
                },
            ),
            (rest * 0.74, leaf(&[PREVIEW])),
            (
                rest * 0.26,
                N::Split {
                    dir: "vertical",
                    kids: vec![
                        (controls, leaf(&[CONTROLS])),
                        (1.0 - controls, leaf(&[MIXER])),
                    ],
                },
            ),
        ],
    }
}

struct Window {
    tree: N,
    rect: Option<[f64; 4]>,
}

struct Model {
    main: Option<N>,
    windows: Vec<Window>,
}

fn rect_of(v: &Rv) -> Option<[f64; 4]> {
    let v = v.some().unwrap_or(v);
    let v = v.unwrap_newtype();
    let min = v.field("min")?;
    let max = v.field("max")?;
    let (x0, y0) = (min.field("x")?.as_f64()?, min.field("y")?.as_f64()?);
    let (x1, y1) = (max.field("x")?.as_f64()?, max.field("y")?.as_f64()?);
    ([x0, y0, x1, y1].iter().all(|n| n.is_finite()) && x1 > x0 && y1 > y0).then_some([
        x0,
        y0,
        x1 - x0,
        y1 - y0,
    ])
}

fn point(v: &Rv) -> Option<(f64, f64)> {
    let v = v.some()?.unwrap_newtype();
    Some((v.field("x")?.as_f64()?, v.field("y")?.as_f64()?))
}

fn window_rect(state: &Rv, wide: bool) -> Option<[f64; 4]> {
    if let Some(r) = state.field("screen_rect").and_then(rect_of) {
        return Some(r);
    }
    let (x, y) = state.field("next_position").and_then(point)?;
    let (w, h) = state.field("next_size").and_then(point).unwrap_or(if wide {
        (640.0, 380.0)
    } else {
        (340.0, 380.0)
    });
    Some([x, y, w, h])
}

fn tree_nodes(t: &Rv) -> Option<&[Rv]> {
    let t = t.unwrap_newtype();
    t.field("nodes").and_then(Rv::seq)
}

fn read_model(root: &Rv, b: &mut Build) -> Result<Model, String> {
    let root = root.unwrap_newtype();
    let surfaces = root
        .field("surfaces")
        .and_then(Rv::seq)
        .ok_or("the layout has no \"surfaces\" list")?;
    let mut model = Model {
        main: None,
        windows: Vec::new(),
    };
    for (si, s) in surfaces.iter().enumerate() {
        let Some((name, args)) = s.variant() else {
            continue;
        };
        let tree = args.first().and_then(|t| {
            let nodes = tree_nodes(t)?;
            let mut seen = vec![false; nodes.len()];
            node(nodes, 0, 0, &mut seen, b).and_then(tidy)
        });
        match name {
            "Main" if si == 0 || model.main.is_none() => model.main = tree,
            "Window" => {
                if let Some(tree) = tree {
                    let wide = {
                        let mut t = Vec::new();
                        collect_tabs(&tree, &mut t);
                        t.iter()
                            .any(|x| matches!(x, Tab::Known(i) if DOCKS[*i].wide))
                    };
                    let rect = args.get(1).and_then(|st| window_rect(st, wide));
                    model.windows.push(Window { tree, rect });
                }
            }
            _ => {}
        }
    }
    if model.main.is_none() && model.windows.is_empty() {
        return Err("the layout holds no docks".into());
    }
    Ok(model)
}

fn all_tabs(m: &Model) -> Vec<Tab> {
    let mut t = Vec::new();
    if let Some(n) = &m.main {
        collect_tabs(n, &mut t);
    }
    for w in &m.windows {
        collect_tabs(&w.tree, &mut t);
    }
    t
}

struct Emit {
    groups: Vec<Value>,
    docks: BTreeMap<String, Value>,
    counter: usize,
}

fn emit(n: &N, surface: &str, e: &mut Emit) -> Value {
    match n {
        N::Tabs {
            tabs,
            active,
            collapsed,
            tab_bar_hidden,
        } => {
            e.counter += 1;
            let gid = format!("g{}", e.counter);
            let ids: Vec<String> = tabs.iter().map(Tab::panel).collect();
            for (i, t) in tabs.iter().enumerate() {
                e.docks.insert(
                    t.panel(),
                    json!({
                        "state": if surface == "main" { "docked" } else { "floating" },
                        "group": gid,
                        "tab_index": i,
                        "active": i == *active,
                    }),
                );
            }
            e.groups.push(json!({
                "id": gid,
                "surface": surface,
                "tabs": ids,
                "active": tabs.get(*active).map(Tab::panel),
                "collapsed": collapsed,
                "tab_bar_hidden": tab_bar_hidden,
            }));
            json!({ "type": "tabs", "group": gid, "tabs": ids, "active": active })
        }
        N::Split { dir, kids } => {
            let total: f64 = kids.iter().map(|(s, _)| *s).sum::<f64>().max(f64::EPSILON);
            json!({
                "type": "split",
                "dir": dir,
                "children": kids.iter().map(|(s, k)| json!({
                    "share": round4(s / total),
                    "node": emit(k, surface, e),
                })).collect::<Vec<_>>(),
            })
        }
        N::Grid { columns, kids } => json!({
            "type": "grid",
            "columns": columns,
            "children": kids.iter().map(|k| emit(k, surface, e)).collect::<Vec<_>>(),
        }),
    }
}

fn apply_updates(m: &mut Model, ctx: &Ctx, notes: &mut Vec<String>) -> bool {
    // `Layout::load_migrated`: one-time updates recorded in `ui.layout_rev`.
    let mut simple = ctx.simple_mode;
    let prop = Tab::Known(PROPERTIES);
    if ctx.layout_rev < 1 {
        let had = all_tabs(m).contains(&prop);
        m.main = m
            .main
            .take()
            .and_then(|n| remove_tab(n, &prop))
            .and_then(tidy);
        m.windows = std::mem::take(&mut m.windows)
            .into_iter()
            .filter_map(|w| {
                remove_tab(w.tree, &prop)
                    .and_then(tidy)
                    .map(|tree| Window { tree, rect: w.rect })
            })
            .collect();
        if had {
            notes.push("layout revision 1: the Properties dock was closed (it opens from a source's right-click menu)".into());
        }
    }
    if ctx.layout_rev < 2 && simple {
        simple = false;
        notes.push("layout revision 2: a profile with an arranged layout keeps the full interface, so Simple mode is off".into());
    }
    // `ensure_preview`: a canvas must exist somewhere.
    let tabs = all_tabs(m);
    if !tabs.contains(&Tab::Known(PREVIEW)) && !tabs.contains(&Tab::Known(VERTICAL)) {
        let pv = leaf(&[PREVIEW]);
        m.main = Some(match m.main.take() {
            None => pv,
            Some(old) => N::Split {
                dir: "horizontal",
                kids: vec![(0.6, pv), (0.4, old)],
            },
        });
        notes.push("the layout had no canvas; the Preview dock was added".into());
    }
    simple
}

/// The default arrangement `Layout::load` builds when there is no usable saved tree: the Ferrous
/// preset (Simple preset in Simple mode), then the pre-layout `ui.docks` flags.
fn default_model(ctx: &Ctx, warnings: &mut Vec<String>) -> Model {
    let mut main = preset(ctx.simple_mode);
    let mut windows = Vec::new();
    for i in [SCENES, SOURCES, CONTROLS, MIXER, PROPERTIES] {
        match ctx.dock_flags.get(DOCKS[i].egui).map(String::as_str) {
            Some("Hidden") => {
                main = remove_tab(main, &Tab::Known(i))
                    .and_then(tidy)
                    .unwrap_or(leaf(&[PREVIEW]))
            }
            Some("Floating") => {
                main = remove_tab(main, &Tab::Known(i))
                    .and_then(tidy)
                    .unwrap_or(leaf(&[PREVIEW]));
                windows.push(Window {
                    tree: leaf(&[i]),
                    rect: Some([200.0, 150.0, 340.0, 380.0]),
                });
            }
            _ => {}
        }
    }
    let mut bottom = Vec::new();
    for i in [STATS, PERFORMANCE] {
        match ctx.dock_flags.get(DOCKS[i].egui).map(String::as_str) {
            Some("Docked") => bottom.push(i),
            Some("Floating") => windows.push(Window {
                tree: leaf(&[i]),
                rect: Some([260.0, 200.0, 640.0, 380.0]),
            }),
            _ => {}
        }
    }
    if !bottom.is_empty() {
        warnings.push("Stats/Performance were docked by the old show/hide switches; they are placed together in a group under the canvas (egui placed each in its own split)".into());
        main = N::Split {
            dir: "vertical",
            kids: vec![(0.70, main), (0.30, leaf(&bottom))],
        };
    }
    Model {
        main: Some(main),
        windows,
    }
}

/// What `finish` reports besides the tree.
struct Head<'a> {
    state: &'a str,
    source: &'a str,
    simple: bool,
    defaulted: bool,
}

fn finish(
    mut model: Model,
    head: Head,
    ctx: &Ctx,
    mut warnings: Vec<String>,
    notes: Vec<String>,
) -> Value {
    let Head {
        state,
        source,
        simple,
        defaulted,
    } = head;
    // Customs known from the profile get a row even when closed.
    let mut customs: Vec<u32> = ctx.custom_docks.clone().unwrap_or_default();
    for t in all_tabs(&model) {
        if let Tab::Custom(n) = t {
            customs.push(n);
        }
    }
    customs.sort_unstable();
    customs.dedup();

    let mut e = Emit {
        groups: Vec::new(),
        docks: BTreeMap::new(),
        counter: 0,
    };
    let main = model.main.take().map(|n| emit(&n, "main", &mut e));
    let mut floating = Vec::new();
    for (k, w) in model.windows.iter().enumerate() {
        let surface = format!("float{}", k + 1);
        let tree = emit(&w.tree, &surface, &mut e);
        let mut t = Vec::new();
        collect_tabs(&w.tree, &mut t);
        let wide = t
            .iter()
            .any(|x| matches!(x, Tab::Known(i) if DOCKS[*i].wide));
        floating.push(json!({
            "id": surface,
            "tree": tree,
            "rect": w.rect.map(|r| json!({ "x": round4(r[0]), "y": round4(r[1]), "w": round4(r[2]), "h": round4(r[3]) })),
            "default_size": if wide { json!({ "w": 640, "h": 380 }) } else { json!({ "w": 340, "h": 380 }) },
        }));
    }

    let mut docks = Vec::new();
    let row = |panel: &str, egui: &str, title: &str, qml: &str, e: &Emit| -> Value {
        let mut o = Map::new();
        o.insert("id".into(), json!(panel));
        o.insert("egui_id".into(), json!(egui));
        o.insert("title".into(), json!(title));
        o.insert("qml".into(), json!(qml));
        match e.docks.get(panel) {
            Some(Value::Object(m)) => {
                for (k, v) in m {
                    o.insert(k.clone(), v.clone());
                }
            }
            _ => {
                o.insert("state".into(), json!("closed"));
                o.insert("group".into(), Value::Null);
                o.insert("tab_index".into(), Value::Null);
                o.insert("active".into(), Value::Null);
            }
        }
        Value::Object(o)
    };
    for d in &DOCKS {
        docks.push(row(d.panel, d.egui, d.title, d.qml, &e));
    }
    for n in &customs {
        docks.push(row(
            &format!("custom-{n}"),
            "custom",
            "Custom Dock",
            "BrowserDock",
            &e,
        ));
    }

    let mut out = Map::new();
    out.insert("schema".into(), json!("ferrous.layout.plan/1"));
    out.insert("source".into(), json!(source));
    out.insert("state".into(), json!(state));
    out.insert("defaults_used".into(), json!(defaulted));
    out.insert("simple_mode".into(), json!(simple));
    out.insert("layout_rev".into(), json!(ctx.layout_rev));
    out.insert("applied_migrations".into(), json!(notes));
    out.insert("main".into(), main.unwrap_or(Value::Null));
    out.insert("floating".into(), Value::Array(floating));
    out.insert("groups".into(), Value::Array(e.groups));
    out.insert("docks".into(), Value::Array(docks));
    warnings.dedup();
    out.insert("warnings".into(), json!(warnings));
    out.insert("limits".into(), json!(LIMITS));
    Value::Object(out)
}

/// A plan from RON text. Never fails: an unreadable layout becomes the documented defaults with a
/// warning (`state: "invalid"`).
pub fn from_ron(text: &str, ctx: &Ctx, source: &str) -> Value {
    let mut b = Build {
        warnings: Vec::new(),
        ctx,
    };
    let parsed = ron::parse(text).and_then(|r| read_model(&r, &mut b));
    match parsed {
        Ok(mut model) => {
            let mut notes = Vec::new();
            let simple = apply_updates(&mut model, ctx, &mut notes);
            let w = std::mem::take(&mut b.warnings);
            finish(
                model,
                Head {
                    state: "ok",
                    source,
                    simple,
                    defaulted: false,
                },
                ctx,
                w,
                notes,
            )
        }
        Err(why) => {
            let mut w = vec![format!(
                "the saved layout could not be read ({why}); the default arrangement is used"
            )];
            w.extend(std::mem::take(&mut b.warnings));
            let model = default_model(
                &Ctx {
                    dock_flags: BTreeMap::new(),
                    ..clone_ctx(ctx)
                },
                &mut w,
            );
            finish(
                model,
                Head {
                    state: "invalid",
                    source,
                    simple: ctx.simple_mode,
                    defaulted: true,
                },
                ctx,
                w,
                Vec::new(),
            )
        }
    }
}

fn clone_ctx(c: &Ctx) -> Ctx {
    Ctx {
        simple_mode: c.simple_mode,
        layout_rev: c.layout_rev,
        custom_docks: c.custom_docks.clone(),
        dock_flags: c.dock_flags.clone(),
    }
}

/// A plan when the profile has no saved layout (a profile never arranged, or a pre-layout one).
pub fn missing(ctx: &Ctx, source: &str) -> Value {
    let mut w = Vec::new();
    let model = default_model(ctx, &mut w);
    finish(
        model,
        Head {
            state: "missing",
            source,
            simple: ctx.simple_mode,
            defaulted: true,
        },
        ctx,
        w,
        Vec::new(),
    )
}

/// The plan for a whole converted profile: the current layout, the parked Advanced layout and the
/// named ones.
pub fn for_settings(s: &ferrous_core::Settings, rev: u32) -> Value {
    let ctx = Ctx {
        simple_mode: s.ui.simple_mode,
        layout_rev: rev,
        custom_docks: Some(s.ui.custom_docks.iter().map(|c| c.id).collect()),
        dock_flags: s
            .ui
            .docks
            .iter()
            .map(|(k, v)| (k.clone(), format!("{v:?}")))
            .collect(),
    };
    let mut plan = match s.ui.layout.as_deref() {
        Some(t) if !t.trim().is_empty() => from_ron(t, &ctx, "ui.layout"),
        _ => missing(&ctx, "ui.layout"),
    };
    let side = |t: &str, name: &str| {
        // Parked and named layouts are not subject to the one-time updates of the live one.
        let c = Ctx {
            layout_rev: 2,
            ..clone_ctx(&ctx)
        };
        from_ron(t, &c, name)
    };
    if let Some(t) = s.ui.advanced_layout.as_deref() {
        plan["advanced"] = side(t, "ui.advanced_layout");
    }
    let saved: Vec<Value> = s
        .ui
        .saved_layouts
        .iter()
        .map(|(name, t)| json!({ "name": name, "plan": side(t, &format!("ui.saved_layouts.{name}")) }))
        .collect();
    plan["saved"] = Value::Array(saved);
    plan["lock_layout"] = json!(s.ui.lock_layout);
    plan
}
