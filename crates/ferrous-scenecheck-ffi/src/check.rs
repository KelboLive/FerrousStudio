//! The checks. Every check has a stable `code`; a finding's `id` is `code@path`, so the same
//! collection always produces the same ids and a repair can name a finding.
//!
//! The collection is read as a JSON value, not as a typed `SceneCollection`: a typed parse would
//! refuse the very files this crate exists to diagnose, and would drop source kinds and filters
//! this build does not know.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

/// Findings kept in the output. The counts always cover every finding; `truncated` says when the
/// list was cut.
pub(crate) const MAX_FINDINGS: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warn,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warn => "warn",
            Severity::Info => "info",
        }
    }
}

/// What a repair will do, by position in the collection as checked.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    RenameScene {
        scene: usize,
    },
    FillName {
        scene: usize,
        item: usize,
    },
    ClampTracks {
        scene: usize,
        item: usize,
    },
    ClampMonitor {
        scene: usize,
        item: usize,
    },
    ResetField {
        scene: usize,
        item: usize,
        field: &'static str,
        value: f64,
    },
    ClampCurrent,
    RemoveItem {
        scene: usize,
        item: usize,
    },
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub id: String,
    pub code: &'static str,
    pub severity: Severity,
    pub path: String,
    pub message: String,
    /// `(kind, label)` of the repair a caller may ask for, and what it does.
    pub fix: Option<(&'static str, String)>,
    pub plan: Option<Plan>,
}

impl Finding {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "code": self.code,
            "severity": self.severity.as_str(),
            "path": self.path,
            "message": self.message,
            "fix": self.fix.as_ref().map(|(k, l)| json!({ "kind": k, "label": l })),
        })
    }
}

#[derive(Debug, Default)]
pub struct Options {
    /// `None`: kinds are not checked.
    pub supported_kinds: Option<Vec<String>>,
    pub check_paths: bool,
}

impl Options {
    /// `null` / blank text is the defaults. Anything else must be an object with only the known
    /// names: a misspelt option that is silently ignored would turn a check off unnoticed.
    pub fn parse(text: Option<&str>) -> Result<Options, String> {
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            return Ok(Options::default());
        };
        let v: Value =
            serde_json::from_str(text).map_err(|e| format!("options are not JSON: {e}"))?;
        if v.is_null() {
            return Ok(Options::default());
        }
        let obj = v.as_object().ok_or("options must be a JSON object")?;
        let mut o = Options::default();
        for (k, v) in obj {
            match k.as_str() {
                "supported_kinds" => match v {
                    Value::Null => {}
                    Value::Array(a) => {
                        let mut kinds = Vec::with_capacity(a.len());
                        for x in a {
                            kinds.push(
                                x.as_str()
                                    .ok_or("supported_kinds must be an array of strings")?
                                    .to_string(),
                            );
                        }
                        o.supported_kinds = Some(kinds);
                    }
                    _ => return Err("supported_kinds must be an array of strings or null".into()),
                },
                "check_paths" => match v {
                    Value::Bool(b) => o.check_paths = *b,
                    Value::Null => {}
                    _ => return Err("check_paths must be true or false".into()),
                },
                other => return Err(format!("unknown option \"{other}\"")),
            }
        }
        Ok(o)
    }
}

pub struct Report {
    pub findings: Vec<Finding>,
    pub errors: usize,
    pub warns: usize,
    pub infos: usize,
    pub truncated: bool,
}

impl Report {
    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.errors == 0,
            "findings": self.findings.iter().map(Finding::to_json).collect::<Vec<_>>(),
            "counts": { "error": self.errors, "warn": self.warns, "info": self.infos },
            "truncated": self.truncated,
        })
    }
}

struct Sink {
    findings: Vec<Finding>,
    errors: usize,
    warns: usize,
    infos: usize,
    cap: usize,
    truncated: bool,
}

impl Sink {
    fn add(
        &mut self,
        code: &'static str,
        severity: Severity,
        path: String,
        message: String,
        fix: Option<(&'static str, String, Plan)>,
    ) {
        match severity {
            Severity::Error => self.errors += 1,
            Severity::Warn => self.warns += 1,
            Severity::Info => self.infos += 1,
        }
        if self.findings.len() >= self.cap {
            self.truncated = true;
            return;
        }
        let (fix, plan) = match fix {
            Some((k, l, p)) => (Some((k, l)), Some(p)),
            None => (None, None),
        };
        self.findings.push(Finding {
            id: format!("{code}@{path}"),
            code,
            severity,
            path,
            message,
            fix,
            plan,
        });
    }
}

/// Source sizes the collection records (a colour, a test pattern, a browser page, a capture
/// device's chosen resolution). Capture kinds have no size in the file, so a crop of one cannot be
/// judged.
fn known_size(source: &Value) -> Option<(u64, u64)> {
    match source.get("kind")?.as_str()? {
        "color" | "test_pattern" | "browser" => Some((
            source.get("width")?.as_u64()?,
            source.get("height")?.as_u64()?,
        )),
        "video_device" => {
            let r = source.get("resolution")?.as_array()?;
            Some((r.first()?.as_u64()?, r.get(1)?.as_u64()?))
        }
        _ => None,
    }
}

/// True when `v` is a number that fits an `f32` (the type the engine reads). A saved NaN or
/// infinity is written by serde_json as `null`, and a number past `f32::MAX` becomes infinite when
/// read, so both count as not finite.
fn finite_f32(v: &Value) -> Option<bool> {
    match v {
        Value::Null => Some(false),
        Value::Number(n) => {
            let f = n.as_f64()?;
            Some(f.is_finite() && f.abs() <= f32::MAX as f64)
        }
        _ => None,
    }
}

/// The transform fields checked for finiteness, with the value a repair resets them to.
const TRANSFORM_FIELDS: [(&str, f64); 6] = [
    ("x", 0.0),
    ("y", 0.0),
    ("scale_x", 1.0),
    ("scale_y", 1.0),
    ("opacity", 1.0),
    ("rotation", 0.0),
];

fn is_remote(input: &str) -> bool {
    input.contains("://")
}

/// Strongly connected components (iterative Tarjan, so a long chain of nested scenes cannot
/// overflow the stack). An edge `u -> v` lies on a cycle exactly when both ends share a component.
fn components(adj: &[Vec<usize>]) -> Vec<usize> {
    let n = adj.len();
    let none = usize::MAX;
    let (mut index, mut low) = (vec![none; n], vec![0usize; n]);
    let (mut on_stack, mut comp) = (vec![false; n], vec![none; n]);
    let (mut stack, mut next, mut count) = (Vec::new(), 0usize, 0usize);
    for root in 0..n {
        if index[root] != none {
            continue;
        }
        let mut calls = vec![(root, 0usize)];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&(v, e)) = calls.last() {
            if e < adj[v].len() {
                calls.last_mut().expect("non-empty").1 += 1;
                let w = adj[v][e];
                if index[w] == none {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    calls.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                calls.pop();
                if let Some(&(parent, _)) = calls.last() {
                    low[parent] = low[parent].min(low[v]);
                }
                if low[v] == index[v] {
                    while let Some(w) = stack.pop() {
                        on_stack[w] = false;
                        comp[w] = count;
                        if w == v {
                            break;
                        }
                    }
                    count += 1;
                }
            }
        }
    }
    comp
}

/// Checks a collection. `cap` bounds the findings kept (counts stay exact).
///
/// # Panics
/// Never for any JSON value; a document without a `scenes` array yields an empty report, and the
/// caller rejects it first.
pub fn check(c: &Value, o: &Options, cap: usize) -> Report {
    let mut s = Sink {
        findings: Vec::new(),
        errors: 0,
        warns: 0,
        infos: 0,
        cap,
        truncated: false,
    };
    let empty = Vec::new();
    let scenes = c.get("scenes").and_then(Value::as_array).unwrap_or(&empty);

    // Collection level.
    if scenes.is_empty() {
        s.add(
            "collection_no_scenes",
            Severity::Error,
            "scenes".into(),
            "the collection has no scenes".into(),
            None,
        );
    }
    if let Some(cur) = c.get("current") {
        let bad = match cur.as_u64() {
            Some(i) => !scenes.is_empty() && i as usize >= scenes.len(),
            None => !scenes.is_empty(),
        };
        if bad {
            s.add(
                "current_out_of_range",
                Severity::Warn,
                "current".into(),
                format!(
                    "the current scene is {} but the collection has {} scene{}",
                    cur,
                    scenes.len(),
                    if scenes.len() == 1 { "" } else { "s" }
                ),
                Some((
                    "clamp_current",
                    "Switch to the first scene".into(),
                    Plan::ClampCurrent,
                )),
            );
        }
    }

    // Pre-pass: every id, every scene name, and the nesting graph.
    let name_of = |sc: &Value| sc.get("name").and_then(Value::as_str).map(str::to_owned);
    let mut first_scene: HashMap<String, usize> = HashMap::new();
    for (i, sc) in scenes.iter().enumerate() {
        if let Some(n) = name_of(sc) {
            first_scene.entry(n).or_insert(i);
        }
    }
    let mut all_ids: HashSet<u64> = HashSet::new();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); scenes.len()];
    for (si, sc) in scenes.iter().enumerate() {
        for item in sc.get("items").and_then(Value::as_array).unwrap_or(&empty) {
            if let Some(id) = item.get("id").and_then(Value::as_u64) {
                all_ids.insert(id);
            }
            let src = item.get("source");
            if src.and_then(|s| s.get("kind")).and_then(Value::as_str) == Some("scene") {
                if let Some(t) = src
                    .and_then(|s| s.get("name"))
                    .and_then(Value::as_str)
                    .and_then(|n| first_scene.get(n))
                {
                    adj[si].push(*t);
                }
            }
        }
    }
    let comp = components(&adj);

    // Scenes and items.
    let mut seen_scene_names: HashMap<String, usize> = HashMap::new();
    let mut seen_ids: HashMap<u64, String> = HashMap::new();
    for (si, sc) in scenes.iter().enumerate() {
        let sp = format!("scenes[{si}]");
        let Some(sobj) = sc.as_object() else {
            s.add(
                "structure_invalid",
                Severity::Error,
                sp,
                "the scene is not a JSON object".into(),
                None,
            );
            continue;
        };
        match sobj.get("name").and_then(Value::as_str) {
            Some(n) => {
                if let Some(first) = seen_scene_names.get(n) {
                    s.add(
                        "scene_name_duplicate",
                        Severity::Error,
                        format!("{sp}.name"),
                        format!(
                            "scene \"{n}\" has the same name as scenes[{first}]; a nested scene \
                             that names it can only reach the first"
                        ),
                        Some((
                            "rename_scene",
                            format!("Rename to \"{n} (2)\" (or the next free number)"),
                            Plan::RenameScene { scene: si },
                        )),
                    );
                } else {
                    seen_scene_names.insert(n.to_owned(), si);
                }
            }
            None => s.add(
                "structure_invalid",
                Severity::Error,
                format!("{sp}.name"),
                "the scene has no name text".into(),
                None,
            ),
        }
        let Some(items) = sobj.get("items").and_then(Value::as_array) else {
            s.add(
                "structure_invalid",
                Severity::Error,
                format!("{sp}.items"),
                "the scene has no items list".into(),
                None,
            );
            continue;
        };
        if items.is_empty() {
            s.add(
                "scene_empty",
                Severity::Info,
                sp.clone(),
                "the scene has no sources".into(),
                None,
            );
        }
        let scene_ids: HashSet<u64> = items
            .iter()
            .filter_map(|i| i.get("id").and_then(Value::as_u64))
            .collect();
        let mut seen_item_names: HashMap<&str, usize> = HashMap::new();
        for (ii, item) in items.iter().enumerate() {
            check_item(
                &mut s,
                o,
                &sp,
                si,
                ii,
                item,
                &CollectionView {
                    first_scene: &first_scene,
                    all_ids: &all_ids,
                    comp: &comp,
                    scene_names: scenes,
                },
                &mut seen_ids,
                &mut seen_item_names,
            );
        }
        // Vertical placements.
        if let Some(v) = sobj.get("vertical") {
            match v.as_array() {
                None => s.add(
                    "structure_invalid",
                    Severity::Error,
                    format!("{sp}.vertical"),
                    "vertical placements are not a list".into(),
                    None,
                ),
                Some(list) => {
                    for (k, p) in list.iter().enumerate() {
                        let pp = format!("{sp}.vertical[{k}]");
                        match p.get("item_id").and_then(Value::as_u64) {
                            None => s.add(
                                "structure_invalid",
                                Severity::Error,
                                pp,
                                "the placement has no item_id".into(),
                                None,
                            ),
                            Some(id) if !scene_ids.contains(&id) => s.add(
                                "vertical_item_missing",
                                Severity::Warn,
                                pp,
                                format!("the vertical placement is for item id {id}, which is not in this scene"),
                                None,
                            ),
                            Some(_) => {}
                        }
                    }
                }
            }
        }
    }
    // Groups: parent links and the v1 restrictions, with the model's own path-named message. Only
    // looked at when the collection has a group (or a `parent`), so a v1 collection costs one scan.
    let has_groups = scenes.iter().any(|sc| {
        sc.get("items")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|i| {
                    i.get("parent").is_some()
                        || i.get("source")
                            .and_then(|s| s.get("kind"))
                            .and_then(Value::as_str)
                            == Some("group")
                })
            })
    });
    if has_groups {
        // A collection that does not even parse is described by the other findings.
        if let Ok(typed) = serde_json::from_value::<ferrous_core::SceneCollection>(c.clone()) {
            if let Err(message) = typed.validate_groups() {
                s.add(
                    "group_invalid",
                    Severity::Error,
                    "scenes".into(),
                    message,
                    None,
                );
            }
        }
    }
    Report {
        findings: s.findings,
        errors: s.errors,
        warns: s.warns,
        infos: s.infos,
        truncated: s.truncated,
    }
}

struct CollectionView<'a> {
    first_scene: &'a HashMap<String, usize>,
    all_ids: &'a HashSet<u64>,
    comp: &'a [usize],
    scene_names: &'a [Value],
}

#[allow(clippy::too_many_arguments)]
fn check_item<'a>(
    s: &mut Sink,
    o: &Options,
    sp: &str,
    si: usize,
    ii: usize,
    item: &'a Value,
    view: &CollectionView,
    seen_ids: &mut HashMap<u64, String>,
    seen_names: &mut HashMap<&'a str, usize>,
) {
    let ip = format!("{sp}.items[{ii}]");
    let Some(obj) = item.as_object() else {
        s.add(
            "structure_invalid",
            Severity::Error,
            ip,
            "the item is not a JSON object".into(),
            None,
        );
        return;
    };

    // Id.
    match obj.get("id").and_then(Value::as_u64) {
        None => s.add(
            "structure_invalid",
            Severity::Error,
            format!("{ip}.id"),
            "the item has no whole-number id".into(),
            None,
        ),
        Some(id) => {
            if let Some(first) = seen_ids.get(&id) {
                s.add(
                    "source_id_duplicate",
                    Severity::Error,
                    ip.clone(),
                    format!(
                        "item id {id} is already used by {first}; clones, vertical placements and \
                         hotkeys that name it cannot tell the two apart"
                    ),
                    None,
                );
            } else {
                seen_ids.insert(id, ip.clone());
            }
        }
    }

    // Name.
    let name = obj.get("name").and_then(Value::as_str);
    match name {
        Some(n) if !n.trim().is_empty() => {
            if let Some(first) = seen_names.get(n) {
                s.add(
                    "item_name_duplicate",
                    Severity::Warn,
                    format!("{ip}.name"),
                    format!("item \"{n}\" has the same name as items[{first}] in this scene"),
                    None,
                );
            } else {
                seen_names.insert(n, ii);
            }
        }
        _ => s.add(
            "source_name_empty",
            Severity::Warn,
            format!("{ip}.name"),
            "the source has no name".into(),
            Some((
                "fill_source_name",
                "Name it after its kind".into(),
                Plan::FillName {
                    scene: si,
                    item: ii,
                },
            )),
        ),
    }

    // Source.
    let source = obj.get("source");
    let kind = source.and_then(|s| s.get("kind")).and_then(Value::as_str);
    match kind {
        None => s.add(
            "structure_invalid",
            Severity::Error,
            format!("{ip}.source"),
            "the source has no kind".into(),
            None,
        ),
        Some(k) => {
            if let Some(list) = &o.supported_kinds {
                if !list.iter().any(|x| x == k) {
                    s.add(
                        "source_kind_unsupported",
                        Severity::Warn,
                        ip.clone(),
                        format!("source kind \"{k}\" is not supported by this build"),
                        None,
                    );
                }
            }
        }
    }
    let source_obj = source.filter(|v| v.is_object());

    match kind {
        Some("scene") => match source_obj
            .and_then(|s| s.get("name"))
            .and_then(Value::as_str)
        {
            None => s.add(
                "structure_invalid",
                Severity::Error,
                format!("{ip}.source.name"),
                "the nested scene has no name".into(),
                None,
            ),
            Some(target) => match view.first_scene.get(target) {
                None => s.add(
                    "nested_scene_missing",
                    Severity::Error,
                    ip.clone(),
                    format!("the item nests a scene named \"{target}\", which does not exist"),
                    Some((
                        "remove_item",
                        "Remove this source (destructive)".into(),
                        Plan::RemoveItem {
                            scene: si,
                            item: ii,
                        },
                    )),
                ),
                Some(&t) if view.comp[si] == view.comp[t] => {
                    let own = view.scene_names[si]
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("?");
                    let message = if t == si {
                        format!("scene \"{own}\" nests itself")
                    } else {
                        format!("scene \"{own}\" nests \"{target}\", which leads back to \"{own}\"")
                    };
                    s.add("scene_cycle", Severity::Error, ip.clone(), message, None);
                }
                Some(_) => {}
            },
        },
        Some("clone") => {
            if let Some(id) = source_obj
                .and_then(|s| s.get("source"))
                .and_then(Value::as_u64)
            {
                if !view.all_ids.contains(&id) {
                    s.add(
                        "clone_source_missing",
                        Severity::Warn,
                        ip.clone(),
                        format!("the clone shows item id {id}, which does not exist"),
                        None,
                    );
                }
            }
        }
        _ => {}
    }

    // Transform.
    match obj.get("transform").and_then(Value::as_object) {
        None => s.add(
            "structure_invalid",
            Severity::Error,
            format!("{ip}.transform"),
            "the item has no transform".into(),
            None,
        ),
        Some(t) => check_transform(s, &ip, si, ii, t, source_obj),
    }

    // Audio.
    if let Some(v) = obj.get("audio_tracks") {
        let ok = matches!(v.as_u64(), Some(1..=63));
        if !ok {
            s.add(
                "audio_tracks_out_of_range",
                Severity::Warn,
                format!("{ip}.audio_tracks"),
                format!("audio_tracks is {v}; it is a mask of tracks 1 to 6 and must be 1 to 63"),
                Some((
                    "clamp_audio_tracks",
                    "Keep tracks 1 to 6 (track 1 if none are left)".into(),
                    Plan::ClampTracks {
                        scene: si,
                        item: ii,
                    },
                )),
            );
        }
    }
    if let Some(v) = obj.get("audio_monitor") {
        if !matches!(v.as_u64(), Some(0..=2)) {
            s.add(
                "audio_monitor_out_of_range",
                Severity::Warn,
                format!("{ip}.audio_monitor"),
                format!("audio_monitor is {v}; it must be 0 (off), 1 (monitor) or 2 (monitor and output)"),
                Some((
                    "clamp_audio_monitor",
                    "Limit to 0 to 2".into(),
                    Plan::ClampMonitor { scene: si, item: ii },
                )),
            );
        }
    }

    // keep_running on a hidden item.
    if obj.get("keep_running").and_then(Value::as_bool) == Some(true)
        && obj.get("visible").and_then(Value::as_bool) == Some(false)
    {
        s.add(
            "keep_running_hidden",
            Severity::Info,
            ip.clone(),
            "the item is hidden but set to keep running, so it still uses its source".into(),
            None,
        );
    }

    // Paths.
    if o.check_paths {
        let missing = |s: &mut Sink, path: String, what: &str, value: &str| {
            if value.trim().is_empty() {
                s.add(
                    "path_missing",
                    Severity::Warn,
                    path,
                    format!("the {what} path is empty"),
                    None,
                );
            } else if std::fs::metadata(value).is_err() {
                s.add(
                    "path_missing",
                    Severity::Warn,
                    path,
                    format!("the {what} does not exist or cannot be read: {value}"),
                    None,
                );
            }
        };
        match kind {
            Some("image") => {
                if let Some(p) = source_obj
                    .and_then(|s| s.get("path"))
                    .and_then(Value::as_str)
                {
                    missing(s, format!("{ip}.source.path"), "image", p);
                }
            }
            Some("media") => {
                if let Some(p) = source_obj
                    .and_then(|s| s.get("input"))
                    .and_then(Value::as_str)
                {
                    if !is_remote(p) {
                        missing(s, format!("{ip}.source.input"), "media file", p);
                    }
                }
            }
            _ => {}
        }
        if let Some(filters) = obj.get("video_filters").and_then(Value::as_array) {
            for (fi, f) in filters.iter().enumerate() {
                if f.get("kind").and_then(Value::as_str) == Some("lut") {
                    if let Some(p) = f.get("path").and_then(Value::as_str) {
                        missing(s, format!("{ip}.video_filters[{fi}].path"), "LUT file", p);
                    }
                }
            }
        }
    }
}

fn check_transform(
    s: &mut Sink,
    ip: &str,
    si: usize,
    ii: usize,
    t: &Map<String, Value>,
    source: Option<&Value>,
) {
    for (field, default) in TRANSFORM_FIELDS {
        let Some(v) = t.get(field) else { continue };
        let path = format!("{ip}.transform.{field}");
        match finite_f32(v) {
            None => s.add(
                "structure_invalid",
                Severity::Error,
                path,
                format!("transform {field} is not a number"),
                None,
            ),
            Some(false) => s.add(
                "transform_non_finite",
                Severity::Error,
                path,
                format!("transform {field} is not a finite number"),
                Some((
                    "reset_transform_value",
                    format!("Reset {field} to {default}"),
                    Plan::ResetField {
                        scene: si,
                        item: ii,
                        field,
                        value: default,
                    },
                )),
            ),
            Some(true) => {
                if field.starts_with("scale") && v.as_f64() == Some(0.0) {
                    s.add(
                        "transform_scale_zero",
                        Severity::Error,
                        path,
                        format!("transform {field} is 0, so the source has no size"),
                        Some((
                            "reset_transform_value",
                            format!("Reset {field} to {default}"),
                            Plan::ResetField {
                                scene: si,
                                item: ii,
                                field,
                                value: default,
                            },
                        )),
                    );
                }
            }
        }
    }
    // Crop: left, top, right, bottom in source pixels.
    if let Some(c) = t.get("crop") {
        let path = format!("{ip}.transform.crop");
        let parts: Option<Vec<u64>> = c
            .as_array()
            .filter(|a| a.len() == 4)
            .and_then(|a| a.iter().map(Value::as_u64).collect());
        match parts {
            None => s.add(
                "structure_invalid",
                Severity::Error,
                path,
                "crop is not four whole numbers (left, top, right, bottom)".into(),
                None,
            ),
            Some(p) => {
                if let Some((w, h)) = source
                    .and_then(known_size)
                    .filter(|(w, h)| *w > 0 && *h > 0)
                {
                    if p[0] + p[2] >= w || p[1] + p[3] >= h {
                        s.add(
                            "crop_exceeds_source",
                            Severity::Warn,
                            path,
                            format!(
                                "crop {p:?} (left, top, right, bottom) leaves nothing of a {w}x{h} source"
                            ),
                            None,
                        );
                    }
                }
            }
        }
    }
}
