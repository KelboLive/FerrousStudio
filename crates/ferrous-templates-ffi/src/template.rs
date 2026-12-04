//! Building a template from a scene, validating one, and editing its metadata.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value};

use crate::error::*;
use crate::model::*;

pub(crate) const SCHEMA: &str = "ferrous.template/1";
pub(crate) const NAME_MAX: usize = 128;
pub(crate) const DESCRIPTION_MAX: usize = 4000;
pub(crate) const AUTHOR_MAX: usize = 128;
pub(crate) const SHORT_MAX: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Issue {
    pub path: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Default, Debug)]
pub(crate) struct Report {
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
}

impl Report {
    fn err(&mut self, path: impl Into<String>, code: &'static str, message: impl Into<String>) {
        self.errors.push(Issue {
            path: path.into(),
            code,
            message: message.into(),
        });
    }
    fn warn(&mut self, path: impl Into<String>, code: &'static str, message: impl Into<String>) {
        self.warnings.push(Issue {
            path: path.into(),
            code,
            message: message.into(),
        });
    }
    pub(crate) fn to_json(&self) -> Value {
        let list = |v: &Vec<Issue>| {
            Value::Array(
                v.iter()
                    .map(|i| json!({ "path": i.path, "code": i.code, "message": i.message }))
                    .collect(),
            )
        };
        json!({
            "ok": self.errors.is_empty(),
            "errors": list(&self.errors),
            "warnings": list(&self.warnings),
        })
    }
}

/// What a set of scenes needs: `(source_count, filter_count, sorted kinds)`.
pub(crate) fn summarise(scenes: &[&Value]) -> (usize, usize, Vec<String>) {
    let mut sources = 0;
    let mut filters = 0;
    let mut kinds = BTreeSet::new();
    for s in scenes {
        for item in items_of(s) {
            sources += 1;
            filters += filter_count(item);
            if let Some(k) = kind_of(item) {
                kinds.insert(k.to_string());
            }
        }
    }
    (sources, filters, kinds.into_iter().collect())
}

// ---- validation ---------------------------------------------------------------------------------

fn check_text(r: &mut Report, t: &Map<String, Value>, key: &str, max: usize, required: bool) {
    match t.get(key) {
        None if required => r.err(key, "missing", format!("`{key}` is required")),
        None => {}
        Some(Value::String(s)) => {
            if required && s.trim().is_empty() {
                r.err(key, "empty", format!("`{key}` is empty"));
            }
            if s.chars().count() > max {
                r.err(key, "too_long", format!("`{key}` is over {max} characters"));
            }
            if has_control(s) && key != "description" {
                r.err(
                    key,
                    "control_char",
                    format!("`{key}` has control characters"),
                );
            }
        }
        Some(_) => r.err(key, "type", format!("`{key}` must be text")),
    }
}

/// Checks a template and returns every problem.
pub(crate) fn validate(t: &Value) -> Report {
    let mut r = Report::default();
    let Some(obj) = t.as_object() else {
        r.err("", "malformed", "a template is a JSON object");
        return r;
    };
    match obj.get("schema").and_then(Value::as_str) {
        Some(SCHEMA) => {}
        Some(other) => r.err(
            "schema",
            "schema",
            format!("schema is \"{other}\"; this library reads \"{SCHEMA}\""),
        ),
        None => r.err("schema", "schema", format!("schema must be \"{SCHEMA}\"")),
    }
    check_text(&mut r, obj, "name", NAME_MAX, true);
    check_text(&mut r, obj, "description", DESCRIPTION_MAX, false);
    check_text(&mut r, obj, "author", AUTHOR_MAX, false);
    check_text(&mut r, obj, "created_at", SHORT_MAX, false);
    check_text(&mut r, obj, "app_version", SHORT_MAX, false);

    let mut scenes: Vec<(String, &Value)> = Vec::new();
    match obj.get("scene") {
        Some(s) if s.is_object() => scenes.push(("scene".into(), s)),
        Some(_) => r.err("scene", "type", "`scene` must be a scene object"),
        None => r.err("scene", "missing", "`scene` is required"),
    }
    match obj.get("nested_scenes") {
        None => {}
        Some(Value::Array(list)) => {
            if list.len() > MAX_NESTED {
                r.err(
                    "nested_scenes",
                    "too_many",
                    format!("at most {MAX_NESTED} nested scenes"),
                );
            }
            for (i, s) in list.iter().take(MAX_NESTED).enumerate() {
                if s.is_object() {
                    scenes.push((format!("nested_scenes[{i}]"), s));
                } else {
                    r.err(
                        format!("nested_scenes[{i}]"),
                        "type",
                        "a nested scene is a scene object",
                    );
                }
            }
        }
        Some(_) => r.err("nested_scenes", "type", "`nested_scenes` must be a list"),
    }

    // Scene names.
    let mut names: BTreeMap<String, usize> = BTreeMap::new(); // exact name -> index in `scenes`
    let mut lower: BTreeSet<String> = BTreeSet::new();
    for (i, (path, s)) in scenes.iter().enumerate() {
        match scene_name(s) {
            Some(n)
                if !n.trim().is_empty()
                    && n.chars().count() <= SCENE_NAME_MAX
                    && !has_control(n) =>
            {
                if !lower.insert(n.to_lowercase()) {
                    r.err(
                        format!("{path}.name"),
                        "duplicate_scene_name",
                        "two scenes in the template share a name (names are compared ignoring case)",
                    );
                }
                names.insert(n.to_string(), i);
            }
            Some(_) => r.err(
                format!("{path}.name"),
                "name",
                "a scene name is 1 to 256 characters without control characters",
            ),
            None => r.err(
                format!("{path}.name"),
                "missing",
                "a scene needs a text `name`",
            ),
        }
    }

    // Items: required fields and ids.
    let mut ids: BTreeSet<u64> = BTreeSet::new();
    let mut total_items = 0usize;
    for (path, s) in &scenes {
        let Some(items) = s.get("items").and_then(Value::as_array) else {
            r.err(
                format!("{path}.items"),
                "missing",
                "a scene needs an `items` list",
            );
            continue;
        };
        total_items += items.len();
        if total_items > MAX_ITEMS {
            r.err(
                format!("{path}.items"),
                "too_many",
                "too many sources in the template",
            );
            break;
        }
        for (j, item) in items.iter().enumerate() {
            let p = format!("{path}.items[{j}]");
            let Some(io) = item.as_object() else {
                r.err(&p, "type", "an item is an object");
                continue;
            };
            match io.get("id").and_then(Value::as_u64) {
                Some(id) if id >= 1 => {
                    if !ids.insert(id) {
                        r.err(
                            format!("{p}.id"),
                            "duplicate_id",
                            format!("id {id} is used twice in the template"),
                        );
                    }
                }
                _ => r.err(
                    format!("{p}.id"),
                    "id",
                    "`id` must be a whole number from 1",
                ),
            }
            if !io.get("name").is_some_and(Value::is_string) {
                r.err(
                    format!("{p}.name"),
                    "missing",
                    "an item needs a text `name`",
                );
            }
            if !io.get("visible").is_some_and(Value::is_boolean) {
                r.err(
                    format!("{p}.visible"),
                    "missing",
                    "an item needs a true/false `visible`",
                );
            }
            if !io.get("transform").is_some_and(Value::is_object) {
                r.err(
                    format!("{p}.transform"),
                    "missing",
                    "an item needs a `transform` object",
                );
            }
            match io.get("source") {
                Some(src) if src.is_object() => {
                    if src.get("kind").and_then(Value::as_str).is_none() {
                        r.err(
                            format!("{p}.source.kind"),
                            "missing",
                            "a source needs a text `kind`",
                        );
                    }
                }
                _ => r.err(
                    format!("{p}.source"),
                    "missing",
                    "an item needs a `source` object",
                ),
            }
            for key in ["video_filters", "audio_filters"] {
                if io.get(key).is_some_and(|v| !v.is_array()) {
                    r.err(
                        format!("{p}.{key}"),
                        "type",
                        format!("`{key}` must be a list"),
                    );
                }
            }
        }
    }

    // References.
    let mut edges: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); scenes.len()];
    let mut referenced: BTreeSet<usize> = BTreeSet::new();
    for (si, (path, s)) in scenes.iter().enumerate() {
        let mut local_ids: BTreeSet<u64> = BTreeSet::new();
        for item in items_of(s) {
            if let Some(id) = id_of(item) {
                local_ids.insert(id);
            }
        }
        for (j, item) in items_of(s).iter().enumerate() {
            let p = format!("{path}.items[{j}].source");
            match kind_of(item) {
                Some("scene") => match item["source"].get("name").and_then(Value::as_str) {
                    Some(n) => match names.get(n) {
                        Some(&target) if target == si => r.err(
                            format!("{p}.name"),
                            "nested_cycle",
                            format!("scene \"{n}\" contains itself"),
                        ),
                        Some(&target) => {
                            edges[si].insert(target);
                            referenced.insert(target);
                        }
                        None => r.err(
                            format!("{p}.name"),
                            "nested_outside",
                            format!("nested scene \"{n}\" is not part of the template: a template carries a scene and the scenes it nests, nothing else"),
                        ),
                    },
                    None => r.err(format!("{p}.name"), "missing", "a scene source needs a text `name`"),
                },
                Some("clone") => match item["source"].get("source").and_then(Value::as_u64) {
                    Some(id) if ids.contains(&id) => {}
                    Some(id) => r.err(
                        format!("{p}.source"),
                        "clone_outside",
                        format!("the clone points at item {id}, which is not in the template"),
                    ),
                    None => r.err(format!("{p}.source"), "missing", "a clone needs the id of its original"),
                },
                _ => {}
            }
        }
        if let Some(v) = s.get("vertical") {
            match v.as_array() {
                None => r.err(
                    format!("{path}.vertical"),
                    "type",
                    "`vertical` must be a list",
                ),
                Some(list) => {
                    for (k, p) in list.iter().enumerate() {
                        match p.get("item_id").and_then(Value::as_u64) {
                            Some(id) if local_ids.contains(&id) => {}
                            _ => r.err(
                                format!("{path}.vertical[{k}].item_id"),
                                "vertical_orphan",
                                "a vertical placement must name an item of the same scene",
                            ),
                        }
                    }
                }
            }
        }
    }
    // Cycles among nested scenes.
    if has_cycle(&edges) {
        r.err(
            "scene",
            "nested_cycle",
            "nested scenes contain each other in a loop",
        );
    }
    for (i, (path, _)) in scenes.iter().enumerate().skip(1) {
        if !referenced.contains(&i) {
            r.warn(
                path.clone(),
                "unused_nested_scene",
                "no scene in the template nests this one",
            );
        }
    }

    // Derived fields.
    if r.errors.is_empty() {
        let refs: Vec<&Value> = scenes.iter().map(|(_, s)| *s).collect();
        let (n, f, kinds) = summarise(&refs);
        if obj.get("source_count").and_then(Value::as_u64) != Some(n as u64) {
            r.warn(
                "source_count",
                "count_mismatch",
                format!("`source_count` should be {n}"),
            );
        }
        if obj.get("filter_count").and_then(Value::as_u64) != Some(f as u64) {
            r.warn(
                "filter_count",
                "count_mismatch",
                format!("`filter_count` should be {f}"),
            );
        }
        let listed: Vec<String> = obj
            .get("requires")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        if listed != kinds {
            r.warn(
                "requires",
                "requires_mismatch",
                format!("`requires` should be {kinds:?}"),
            );
        }
    }
    if let Some(ext) = obj.get("external") {
        if !ext.is_array() {
            r.err("external", "type", "`external` must be a list");
        }
    }
    r
}

fn has_cycle(edges: &[BTreeSet<usize>]) -> bool {
    // 0 = unseen, 1 = in progress, 2 = done.
    fn visit(n: usize, edges: &[BTreeSet<usize>], state: &mut [u8]) -> bool {
        state[n] = 1;
        for &m in &edges[n] {
            if state[m] == 1 || (state[m] == 0 && visit(m, edges, state)) {
                return true;
            }
        }
        state[n] = 2;
        false
    }
    let mut state = vec![0u8; edges.len()];
    (0..edges.len()).any(|n| state[n] == 0 && visit(n, edges, &mut state))
}

// ---- external references ------------------------------------------------------------------------

/// Things inside a source that belong to the machine it was made on: `(field, value, kind)`.
/// `kind` is `file` (a path), `device` (a capture device or monitor) or `address` (a network peer).
fn external_of(source: &Value) -> Vec<(String, String, &'static str)> {
    let text = |k: &str| {
        source
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let mut out = Vec::new();
    match source.get("kind").and_then(Value::as_str) {
        Some("image") => {
            if let Some(p) = text("path") {
                out.push(("path".to_string(), p, "file"));
            }
        }
        Some("text") => {
            if let Some(p) = text("from_file") {
                out.push(("from_file".to_string(), p, "file"));
            }
            if let Some(f) = text("font") {
                if f.contains(['\\', '/', ':']) {
                    out.push(("font".to_string(), f, "file"));
                }
            }
        }
        Some("media") => {
            if let Some(p) = text("input") {
                if !p.contains("://") {
                    out.push(("input".to_string(), p, "file"));
                }
            }
        }
        Some("video_device") => {
            if let Some(d) = text("device") {
                out.push(("device".to_string(), d, "device"));
            }
            if let Some(d) = text("audio_device") {
                out.push(("audio_device".to_string(), d, "device"));
            }
        }
        Some("display_capture" | "dxgi_display_capture") => {
            if let Some(i) = source.get("monitor_index").and_then(Value::as_u64) {
                out.push(("monitor_index".to_string(), i.to_string(), "device"));
            }
        }
        Some("link_receiver") => {
            if let Some(s) = text("sender") {
                out.push(("sender".to_string(), s, "address"));
            }
        }
        _ => {}
    }
    out
}

/// Machine-specific things in an item: its source's (see above) and the files its filters name
/// (an LUT, a VST3 bundle). `(field, value, kind)`; filter fields read `video_filters[0].path`.
pub(crate) fn item_external(item: &Value) -> Vec<(String, String, &'static str)> {
    let mut out = item.get("source").map(external_of).unwrap_or_default();
    for (list, kind_field, kinds) in [
        ("video_filters", "path", &["lut"][..]),
        ("audio_filters", "path", &["vst3"][..]),
    ] {
        for (i, f) in item
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let k = f.get("kind").and_then(Value::as_str).unwrap_or("");
            if kinds.contains(&k) {
                if let Some(p) = f
                    .get(kind_field)
                    .and_then(Value::as_str)
                    .filter(|p| !p.is_empty())
                {
                    out.push((format!("{list}[{i}].{kind_field}"), p.to_string(), "file"));
                }
            }
        }
    }
    out
}

// ---- from a scene -------------------------------------------------------------------------------

type Fail = (FerrousTemplatesCode, String);

fn find_scene(scenes: &[Value], selector: &str) -> Result<usize, Fail> {
    let sel = selector.trim();
    if let Some(rest) = sel.strip_prefix('#') {
        return rest
            .parse::<usize>()
            .ok()
            .filter(|i| *i < scenes.len())
            .ok_or_else(|| {
                (
                    FERROUS_TEMPLATES_E_NOT_FOUND,
                    format!("no scene at index {rest}"),
                )
            });
    }
    if let Some(i) = scenes.iter().position(|s| scene_name(s) == Some(sel)) {
        return Ok(i);
    }
    if let Some(i) = sel.parse::<usize>().ok().filter(|i| *i < scenes.len()) {
        return Ok(i);
    }
    Err((
        FERROUS_TEMPLATES_E_NOT_FOUND,
        format!("no scene named \"{sel}\""),
    ))
}

pub(crate) fn collection_scenes(c: &Value) -> Result<&Vec<Value>, Fail> {
    let scenes = c.get("scenes").and_then(Value::as_array).ok_or_else(|| {
        (
            FERROUS_TEMPLATES_E_MALFORMED,
            "the collection has no `scenes` list".to_string(),
        )
    })?;
    if scenes.len() > MAX_SCENES {
        return Err((
            FERROUS_TEMPLATES_E_TOO_LARGE,
            format!("more than {MAX_SCENES} scenes"),
        ));
    }
    let mut items = 0usize;
    for (i, s) in scenes.iter().enumerate() {
        if scene_name(s).is_none() || s.get("items").and_then(Value::as_array).is_none() {
            return Err((
                FERROUS_TEMPLATES_E_MALFORMED,
                format!("scene {i} needs a text `name` and an `items` list"),
            ));
        }
        items += items_of(s).len();
        if items > MAX_ITEMS {
            return Err((
                FERROUS_TEMPLATES_E_TOO_LARGE,
                format!("more than {MAX_ITEMS} sources"),
            ));
        }
        for (j, item) in items_of(s).iter().enumerate() {
            if !item.is_object() || id_of(item).is_none() {
                return Err((
                    FERROUS_TEMPLATES_E_MALFORMED,
                    format!("scene {i} item {j} needs a numeric `id`"),
                ));
            }
        }
    }
    Ok(scenes)
}

pub(crate) fn from_scene(collection: &Value, selector: &str) -> Result<Value, Fail> {
    let scenes = collection_scenes(collection)?;
    let root = find_scene(scenes, selector)?;

    // The scenes the template carries: the chosen one and everything it nests, found by name.
    let by_name = |n: &str| scenes.iter().position(|s| scene_name(s) == Some(n));
    let mut order = vec![root];
    let mut edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut at = 0;
    while at < order.len() {
        let si = order[at];
        at += 1;
        for item in items_of(&scenes[si]) {
            if kind_of(item) != Some("scene") {
                continue;
            }
            let Some(n) = item["source"].get("name").and_then(Value::as_str) else {
                return Err((
                    FERROUS_TEMPLATES_E_VALIDATION,
                    "a nested scene source has no name".into(),
                ));
            };
            let Some(target) = by_name(n) else {
                return Err((
                    FERROUS_TEMPLATES_E_VALIDATION,
                    format!(
                        "scene \"{}\" nests \"{n}\", which does not exist in the collection",
                        scene_name(&scenes[si]).unwrap_or("")
                    ),
                ));
            };
            edges.entry(si).or_default().insert(target);
            if !order.contains(&target) {
                if order.len() > MAX_NESTED {
                    return Err((
                        FERROUS_TEMPLATES_E_TOO_LARGE,
                        "too many nested scenes".into(),
                    ));
                }
                order.push(target);
            }
        }
    }
    let position: BTreeMap<usize, usize> = order.iter().enumerate().map(|(p, s)| (*s, p)).collect();
    let dense: Vec<BTreeSet<usize>> = order
        .iter()
        .map(|si| {
            edges
                .get(si)
                .map(|set| set.iter().map(|t| position[t]).collect())
                .unwrap_or_default()
        })
        .collect();
    if has_cycle(&dense) {
        return Err((
            FERROUS_TEMPLATES_E_VALIDATION,
            "the scene and the scenes it nests contain each other in a loop".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    for si in &order {
        let n = scene_name(&scenes[*si]).unwrap_or("").to_lowercase();
        if !seen.insert(n.clone()) {
            return Err((
                FERROUS_TEMPLATES_E_VALIDATION,
                format!("two of the scenes to include are both named \"{n}\" (names are compared ignoring case)"),
            ));
        }
    }

    // Every item of the whole collection, to resolve clones that point outside the template.
    let mut everywhere: BTreeMap<u64, &Value> = BTreeMap::new();
    for s in scenes {
        for item in items_of(s) {
            if let Some(id) = id_of(item) {
                everywhere.entry(id).or_insert(item);
            }
        }
    }
    let mut included: BTreeMap<u64, &Value> = BTreeMap::new();
    for si in &order {
        for item in items_of(&scenes[*si]) {
            if let Some(id) = id_of(item) {
                included.entry(id).or_insert(item);
            }
        }
    }

    // Decide what happens to each clone, then which items survive.
    let mut notes: Vec<Value> = Vec::new();
    let mut dropped: BTreeSet<u64> = BTreeSet::new();
    let mut materialised: BTreeMap<u64, Value> = BTreeMap::new(); // item id -> replacement source
    for si in &order {
        for item in items_of(&scenes[*si]) {
            if kind_of(item) != Some("clone") {
                continue;
            }
            let id = id_of(item).unwrap_or(0);
            let label = item.get("name").and_then(Value::as_str).unwrap_or("");
            let Some(target) = item["source"].get("source").and_then(Value::as_u64) else {
                dropped.insert(id);
                notes.push(note(
                    "clone_dropped",
                    format!("\"{label}\" had no original and was left out."),
                ));
                continue;
            };
            if let Some(orig) = included.get(&target) {
                if kind_of(orig) == Some("clone") {
                    dropped.insert(id);
                    notes.push(note("clone_dropped", format!("\"{label}\" is a clone of a clone, which shows nothing; it was left out.")));
                }
                continue;
            }
            match everywhere.get(&target) {
                Some(orig) if !matches!(kind_of(orig), Some("clone" | "scene")) => {
                    materialised.insert(id, orig["source"].clone());
                    notes.push(note(
                        "clone_materialized",
                        format!(
                            "\"{label}\" cloned a source in a scene the template does not carry; it became its own {} source.",
                            kind_of(orig).unwrap_or("")
                        ),
                    ));
                }
                _ => {
                    dropped.insert(id);
                    notes.push(note(
                        "clone_dropped",
                        format!("\"{label}\" cloned a source that cannot travel and was left out."),
                    ));
                }
            }
        }
    }
    // A clone of a dropped item goes too.
    loop {
        let mut changed = false;
        for si in &order {
            for item in items_of(&scenes[*si]) {
                let id = id_of(item).unwrap_or(0);
                if kind_of(item) == Some("clone")
                    && !dropped.contains(&id)
                    && !materialised.contains_key(&id)
                {
                    let target = item["source"]
                        .get("source")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    if dropped.contains(&target) {
                        dropped.insert(id);
                        changed = true;
                        let label = item.get("name").and_then(Value::as_str).unwrap_or("");
                        notes.push(note("clone_dropped", format!("\"{label}\" cloned a source that was left out, so it was left out too.")));
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Template-local ids 1..n, in file order.
    let mut local: BTreeMap<u64, u64> = BTreeMap::new();
    let mut next = 1u64;
    for si in &order {
        for item in items_of(&scenes[*si]) {
            let id = id_of(item).unwrap_or(0);
            if !dropped.contains(&id) {
                local.entry(id).or_insert_with(|| {
                    let n = next;
                    next += 1;
                    n
                });
            }
        }
    }

    let mut out_scenes: Vec<Value> = Vec::new();
    let mut external: Vec<Value> = Vec::new();
    for si in &order {
        let src_scene = &scenes[*si];
        let sname = scene_name(src_scene).unwrap_or("").to_string();
        let mut items: Vec<Value> = Vec::new();
        let mut kept_ids: BTreeSet<u64> = BTreeSet::new();
        for item in items_of(src_scene) {
            let id = id_of(item).unwrap_or(0);
            if dropped.contains(&id) {
                continue;
            }
            let mut it = item.clone();
            let new_id = local[&id];
            it["id"] = json!(new_id);
            if let Some(src) = materialised.get(&id) {
                it["source"] = src.clone();
            } else if kind_of(&it) == Some("clone") {
                let target = item["source"]["source"].as_u64().unwrap_or(0);
                it["source"]["source"] = json!(local[&target]);
            }
            for (field, value, kind) in item_external(&it) {
                external.push(json!({
                    "scene": sname, "item": new_id, "field": field, "value": value, "kind": kind,
                }));
            }
            kept_ids.insert(id);
            items.push(it);
        }
        let mut scene = src_scene.clone();
        scene["items"] = Value::Array(items);
        if let Some(list) = src_scene.get("vertical").and_then(Value::as_array) {
            let mapped: Vec<Value> = list
                .iter()
                .filter_map(|p| {
                    let id = p.get("item_id")?.as_u64()?;
                    if !kept_ids.contains(&id) {
                        return None;
                    }
                    let mut p = p.clone();
                    p["item_id"] = json!(local[&id]);
                    Some(p)
                })
                .collect();
            if mapped.is_empty() {
                scene.as_object_mut().map(|o| o.remove("vertical"));
            } else {
                scene["vertical"] = Value::Array(mapped);
            }
        }
        out_scenes.push(scene);
    }

    let refs: Vec<&Value> = out_scenes.iter().collect();
    let (source_count, filter_count, requires) = summarise(&refs);
    let root_scene = out_scenes.remove(0);
    let name = scene_name(&root_scene).unwrap_or("Template").to_string();

    let mut t = Map::new();
    t.insert("schema".into(), SCHEMA.into());
    t.insert(
        "name".into(),
        Value::String(name.chars().take(NAME_MAX).collect()),
    );
    t.insert("description".into(), "".into());
    t.insert("author".into(), "".into());
    t.insert("created_at".into(), "".into());
    t.insert("app_version".into(), env!("CARGO_PKG_VERSION").into());
    t.insert("scene".into(), root_scene);
    t.insert("source_count".into(), json!(source_count));
    t.insert("filter_count".into(), json!(filter_count));
    t.insert("requires".into(), json!(requires));
    t.insert("nested_scenes".into(), Value::Array(out_scenes));
    t.insert("external".into(), Value::Array(external));
    t.insert("notes".into(), Value::Array(notes));
    let t = Value::Object(t);
    let report = validate(&t);
    if let Some(first) = report.errors.first() {
        return Err((
            FERROUS_TEMPLATES_E_VALIDATION,
            format!(
                "the scene cannot be made into a template: {} ({})",
                first.message, first.code
            ),
        ));
    }
    Ok(t)
}

// ---- metadata -----------------------------------------------------------------------------------

/// Sets `name`, `description`, `author` and `created_at` (each optional in `meta`).
pub(crate) fn set_meta(template: &mut Value, meta: &Value) -> Result<(), Fail> {
    let Some(m) = meta.as_object() else {
        return Err((
            FERROUS_TEMPLATES_E_INVALID,
            "metadata must be a JSON object".into(),
        ));
    };
    for (key, max) in [
        ("name", NAME_MAX),
        ("description", DESCRIPTION_MAX),
        ("author", AUTHOR_MAX),
        ("created_at", SHORT_MAX),
    ] {
        if let Some(v) = m.get(key) {
            let Some(s) = v.as_str() else {
                return Err((FERROUS_TEMPLATES_E_INVALID, format!("`{key}` must be text")));
            };
            if s.chars().count() > max
                || (key != "description" && has_control(s))
                || (key == "name" && s.trim().is_empty())
            {
                return Err((
                    FERROUS_TEMPLATES_E_INVALID,
                    format!("`{key}` is empty, too long or has control characters"),
                ));
            }
            template[key] = Value::String(s.to_string());
        }
    }
    Ok(())
}
