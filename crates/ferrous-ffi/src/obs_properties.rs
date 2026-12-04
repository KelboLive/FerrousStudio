//! The settings form of a running OBS plugin source: its property tree, and its buttons.
//!
//! | Call | Answers |
//! |---|---|
//! | [`ferrous_obs_properties_json`] | the plugin's property tree and its current settings object |
//! | [`ferrous_obs_click_property`] | presses one of the plugin's buttons, then answers like the call above plus `updated` |
//!
//! There is **no write call**. Settings go through `ferrous_source_update_json` with the whole
//! `source` (`{"source":{"kind":"obs_plugin","type_id":…,"name":…,"settings":"<json>"}}`). The engine
//! applies them to the running plugin as a *patch onto the settings the source already holds*
//! ([`ferrous_obs::merge_settings`]): keys the patch does not mention, hidden fields included, keep
//! their values. A shell may therefore send only the fields it changed, or the whole `settings`
//! object it read here; both are safe. A key cannot be removed through a patch. Settings that are not
//! a JSON object are refused by `ferrous_source_update_json` and `ferrous_source_add_json` with
//! `FERROUS_E_INVALID` before anything is stored.
//!
//! ## Threading
//! Both calls **block the calling thread** while the plugin host answers: up to 10 s per host
//! request (`ferrous_obs`'s request timeout, unchanged), and `ferrous_obs_click_property` makes up to
//! two requests (the click, then a fresh tree), so up to 20 s, plus the time to wait behind a request
//! another thread has in flight (the host answers one command at a time). Call them from a worker
//! thread, never from the GUI thread. They create no thread and read no engine state; the handle is
//! only validated.
//!
//! ## Reply shape
//! Both calls write one JSON object to `*out` and return `FERROUS_OK`, so a shell parses one shape:
//!
//! ```text
//! {"ok":bool, "state":"running"|"not_running"|"error",
//!  "properties":[…], "settings":{…}, "error":null|"text", "timed_out":bool, "host_pid":null|N}
//! ```
//!
//! `running`: the host answered; `properties` and `settings` are its. `not_running`: the item has no
//! live host (not an OBS source, still starting, restarting, gave up, or an id that does not exist:
//! the two cannot be told apart here); the list is empty and the shell shows the row's own status
//! text. `error`: the host exists but did not give a tree; `error` is the text, `timed_out` says it
//! was silence (offer Retry) and not a refusal. `ok` is true for `running` and `not_running`.
//! The click reply adds `"updated":bool`.
//!
//! Each property is `{"name","description","kind","visible","enabled","readonly", …}` with `kind` one
//! of `bool int float text path list color button font group other`, and by kind:
//! `int`/`float` → `range:{min,max,step}`, `suffix`; `text` → `multiline`, `password`, `info`
//! (`readonly` is true for `info`); `path` → `filter`, `directory`, `save`; `list` →
//! `items:[{"name","value"}]`; `color` → `alpha`; `group` → `properties:[…]` (the same shape,
//! nested); `other` → `obs_type`. Nothing the host reports is dropped. Colour values inside
//! `settings` are libobs's integers (`0xAABBGGRR`); this layer does not convert them.
//!
//! ## Ownership
//! The `char**` result is Rust-allocated UTF-8; free it with [`crate::ferrous_string_free`]. A null
//! `out` is `FERROUS_E_INVALID` and writes nothing.
//!
//! **Unverified here:** written without a compiler or a run.

use std::collections::HashMap;
use std::ffi::c_char;

use ferrous_obs::{Host, Property, PropertyKind, RequestTimeout};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};

use crate::engine::{as_ref, FerrousEngine};
use crate::error::{
    begin, guard, set_last_error, FerrousCode, FERROUS_E_ENGINE, FERROUS_E_INVALID, FERROUS_OK,
};
use crate::strings::{input_str, write_string};

/// What the host reported for one source: the tree and the current settings object.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tree {
    pub(crate) properties: Vec<Property>,
    pub(crate) settings: Value,
}

/// Why a request to the host failed.
#[derive(Debug, PartialEq)]
pub(crate) enum HostError {
    /// The host did not answer in time (or exited).
    Timeout(String),
    /// The host answered with an error, or the request could not be sent.
    Failed(String),
}

impl HostError {
    fn text(&self) -> &str {
        match self {
            HostError::Timeout(t) | HostError::Failed(t) => t,
        }
    }
}

/// The part of a running host these calls need; a seam so the shapes are testable without one.
pub(crate) trait PropertyHost {
    fn pid(&self) -> u32;
    /// Distinguishes host processes; a cached tree is only valid for the host that produced it.
    fn epoch(&self) -> u64;
    fn tree(&self) -> Result<Tree, HostError>;
    fn press(&self, name: &str) -> Result<(), HostError>;
}

fn host_error(e: anyhow::Error) -> HostError {
    let text = format!("{e:#}");
    if e.downcast_ref::<RequestTimeout>().is_some() {
        HostError::Timeout(text)
    } else {
        HostError::Failed(text)
    }
}

impl PropertyHost for Host {
    fn pid(&self) -> u32 {
        Host::pid(self)
    }
    fn epoch(&self) -> u64 {
        Host::epoch(self)
    }
    fn tree(&self) -> Result<Tree, HostError> {
        self.properties()
            .map(|(properties, settings)| Tree {
                properties,
                settings,
            })
            .map_err(host_error)
    }
    fn press(&self, name: &str) -> Result<(), HostError> {
        self.click(name).map_err(host_error)
    }
}

// ---------------------------------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------------------------------

/// One property as the documented JSON object. Lossless: every field of [`Property`] is present.
pub(crate) fn property_json(p: &Property) -> Value {
    let mut o = Map::new();
    o.insert("name".into(), json!(p.name));
    o.insert("description".into(), json!(p.description));
    o.insert("visible".into(), json!(p.visible));
    o.insert("enabled".into(), json!(p.enabled));
    let mut readonly = false;
    let kind = match &p.kind {
        PropertyKind::Bool => "bool",
        PropertyKind::Int {
            min,
            max,
            step,
            suffix,
        } => {
            o.insert(
                "range".into(),
                json!({"min": min, "max": max, "step": step}),
            );
            o.insert("suffix".into(), json!(suffix));
            "int"
        }
        PropertyKind::Float {
            min,
            max,
            step,
            suffix,
        } => {
            o.insert(
                "range".into(),
                json!({"min": min, "max": max, "step": step}),
            );
            o.insert("suffix".into(), json!(suffix));
            "float"
        }
        PropertyKind::Text {
            multiline,
            password,
            info,
        } => {
            readonly = *info;
            o.insert("multiline".into(), json!(multiline));
            o.insert("password".into(), json!(password));
            o.insert("info".into(), json!(info));
            "text"
        }
        PropertyKind::Path {
            filter,
            directory,
            save,
        } => {
            o.insert("filter".into(), json!(filter));
            o.insert("directory".into(), json!(directory));
            o.insert("save".into(), json!(save));
            "path"
        }
        PropertyKind::List { items } => {
            let items: Vec<Value> = items
                .iter()
                .map(|(name, value)| json!({"name": name, "value": value}))
                .collect();
            o.insert("items".into(), Value::Array(items));
            "list"
        }
        PropertyKind::Color { alpha } => {
            o.insert("alpha".into(), json!(alpha));
            "color"
        }
        PropertyKind::Button => "button",
        PropertyKind::Font => "font",
        PropertyKind::Group { properties } => {
            let inner: Vec<Value> = properties.iter().map(property_json).collect();
            o.insert("properties".into(), Value::Array(inner));
            "group"
        }
        PropertyKind::Other { obs_type } => {
            o.insert("obs_type".into(), json!(obs_type));
            "other"
        }
    };
    o.insert("kind".into(), json!(kind));
    o.insert("readonly".into(), json!(readonly));
    Value::Object(o)
}

fn envelope(
    state: &str,
    tree: Option<&Tree>,
    error: Option<&str>,
    timed_out: bool,
    pid: Option<u32>,
) -> Value {
    let properties: Vec<Value> = tree
        .map(|t| t.properties.iter().map(property_json).collect())
        .unwrap_or_default();
    let settings = tree
        .map(|t| t.settings.clone())
        .unwrap_or_else(|| json!({}));
    json!({
        "ok": state != "error",
        "state": state,
        "properties": properties,
        "settings": settings,
        "error": error,
        "timed_out": timed_out,
        "host_pid": pid,
    })
}

fn not_running() -> Value {
    envelope("not_running", None, None, false, None)
}

fn failed(host: &dyn PropertyHost, e: &HostError) -> Value {
    envelope(
        "error",
        None,
        Some(e.text()),
        matches!(e, HostError::Timeout(_)),
        Some(host.pid()),
    )
}

/// The reply for `ferrous_obs_properties_json`, and the tree to cache for the click that may follow.
pub(crate) fn properties_value(host: Option<&dyn PropertyHost>) -> (Value, Option<Tree>) {
    let Some(host) = host else {
        return (not_running(), None);
    };
    match host.tree() {
        Ok(tree) => (
            envelope("running", Some(&tree), None, false, Some(host.pid())),
            Some(tree),
        ),
        Err(e) => (failed(host, &e), None),
    }
}

// ---------------------------------------------------------------------------------------------------
// Clicks
// ---------------------------------------------------------------------------------------------------

/// The first button called `name`, searching groups.
fn find_button<'a>(list: &'a [Property], name: &str) -> Option<&'a Property> {
    for p in list {
        match &p.kind {
            PropertyKind::Button if p.name == name => return Some(p),
            PropertyKind::Group { properties } => {
                if let Some(found) = find_button(properties, name) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

/// Why `name` cannot be pressed in `tree`, or `None` when it can.
fn refusal(tree: &Tree, name: &str) -> Option<String> {
    match find_button(&tree.properties, name) {
        None => Some(format!("the plugin has no button named \"{name}\"")),
        Some(b) if !b.enabled => Some(format!("the button \"{name}\" is disabled")),
        Some(b) if !b.visible => Some(format!("the button \"{name}\" is not visible")),
        Some(_) => None,
    }
}

/// What a click came to.
#[derive(Debug, PartialEq)]
pub(crate) enum Clicked {
    /// `name` is not a pressable button (unknown, disabled or hidden): `FERROUS_E_INVALID`.
    Invalid(String),
    /// The reply to hand back, and the tree to cache (the fresh one, when there is one).
    Done(Value, Option<Tree>),
}

/// Presses `name` and answers with the tree as it is afterwards.
///
/// `before` is the last tree the shell was shown (cached by [`ferrous_obs_properties_json`]); with it
/// a click is two host requests, the press and one fresh tree. Without it (or when it says the button
/// cannot be pressed, which may only mean it is out of date) a fresh tree is fetched first.
/// `updated` is whether the tree after the press differs from `before`: any setting value, or any
/// property's visibility, enabled flag, range, list items or description. When `before` was
/// supplied it is what the shell is showing, so `updated: false` means "nothing on screen is stale".
pub(crate) fn click_value(
    host: Option<&dyn PropertyHost>,
    name: &str,
    before: Option<Tree>,
) -> Clicked {
    let Some(host) = host else {
        let mut v = not_running();
        v["updated"] = json!(false);
        return Clicked::Done(v, None);
    };
    let error = |e: HostError| {
        let mut v = failed(host, &e);
        v["updated"] = json!(false);
        Clicked::Done(v, None)
    };
    // `shown` is what the shell is displaying (or, with no cached copy, the tree fetched now); it is
    // what `updated` is measured against, even when a refresh below finds the plugin has moved on.
    let (shown, fetched) = match before {
        Some(t) => (t, false),
        None => match host.tree() {
            Ok(t) => (t, true),
            Err(e) => return error(e),
        },
    };
    if let Some(why) = refusal(&shown, name) {
        if fetched {
            return Clicked::Invalid(why);
        }
        // The copy the shell holds may be old: look again before refusing.
        match host.tree() {
            Ok(fresh) => {
                if let Some(why) = refusal(&fresh, name) {
                    return Clicked::Invalid(why);
                }
            }
            Err(e) => return error(e),
        }
    }
    if let Err(e) = host.press(name) {
        return error(e);
    }
    let after = match host.tree() {
        Ok(t) => t,
        Err(e) => return error(e),
    };
    let mut v = envelope("running", Some(&after), None, false, Some(host.pid()));
    v["updated"] = json!(after != shown);
    Clicked::Done(v, Some(after))
}

// ---------------------------------------------------------------------------------------------------
// The last tree each source's shell was shown
// ---------------------------------------------------------------------------------------------------

/// Item id -> (host epoch, tree). Bounded by the number of OBS sources; entries for hosts that are
/// gone are replaced on the next read and ignored until then (the epoch no longer matches).
fn cache() -> &'static Mutex<HashMap<u64, (u64, Tree)>> {
    static C: std::sync::LazyLock<Mutex<HashMap<u64, (u64, Tree)>>> =
        std::sync::LazyLock::new(Default::default);
    &C
}

fn remember(id: u64, host: Option<&dyn PropertyHost>, tree: Option<Tree>) {
    let mut c = cache().lock();
    match (host, tree) {
        (Some(h), Some(t)) => {
            c.insert(id, (h.epoch(), t));
        }
        _ => {
            c.remove(&id);
        }
    }
}

fn recall(id: u64, host: &dyn PropertyHost) -> Option<Tree> {
    cache()
        .lock()
        .get(&id)
        .filter(|(epoch, _)| *epoch == host.epoch())
        .map(|(_, t)| t.clone())
}

// ---------------------------------------------------------------------------------------------------
// Exports
// ---------------------------------------------------------------------------------------------------

/// The property tree and current settings of the OBS plugin source for scene item `id`, as the JSON
/// described in the module documentation.
///
/// **Blocks** up to 10 s while the host answers; call from a worker thread. An item with no live host
/// (including an id that does not exist) answers `state: "not_running"`, not an error code.
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_properties_json(
    handle: *mut FerrousEngine,
    id: u64,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        if let Err(code) = unsafe { as_ref(handle) } {
            return code;
        }
        if out.is_null() {
            set_last_error("null output string pointer");
            return FERROUS_E_INVALID;
        }
        let live = ferrous_obs::live_host(id);
        let host = live.as_deref().map(|h| h as &dyn PropertyHost);
        let (value, tree) = properties_value(host);
        remember(id, host, tree);
        write_value(out, &value)
    })
}

/// Presses the plugin button `name` of scene item `id`, then answers like
/// [`ferrous_obs_properties_json`] with `"updated"` added: whether the plugin's settings or any
/// property (visibility, enabled, items, range) differ from what the last
/// [`ferrous_obs_properties_json`] call showed. The reply carries the new tree, so a shell refreshes
/// its form from it without a second call.
///
/// `name` must be the `name` of a visible, enabled `button` property; anything else (unknown, a
/// different kind, disabled, hidden, empty) is `FERROUS_E_INVALID` with the reason through
/// `ferrous_engine_last_error`, and nothing is sent to the plugin. An item with no live host answers
/// `state: "not_running"`, `updated: false`.
///
/// **Blocks** up to 20 s (two host requests of up to 10 s each); call from a worker thread.
///
/// # Safety
/// `handle` must be null or live; `name` must be a NUL-terminated UTF-8 string; `out` must be null or
/// writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_obs_click_property(
    handle: *mut FerrousEngine,
    id: u64,
    name: *const c_char,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        // SAFETY: the caller passes the handle it received.
        if let Err(code) = unsafe { as_ref(handle) } {
            return code;
        }
        if out.is_null() {
            set_last_error("null output string pointer");
            return FERROUS_E_INVALID;
        }
        // SAFETY: the caller guarantees the pointer contract.
        let name = match unsafe { input_str(name) } {
            Ok(name) => name,
            Err(code) => return code,
        };
        if name.trim().is_empty() {
            set_last_error("the property name is empty");
            return FERROUS_E_INVALID;
        }
        let live = ferrous_obs::live_host(id);
        let host = live.as_deref().map(|h| h as &dyn PropertyHost);
        let before = host.and_then(|h| recall(id, h));
        match click_value(host, name, before) {
            Clicked::Invalid(why) => {
                set_last_error(why);
                FERROUS_E_INVALID
            }
            Clicked::Done(value, tree) => {
                remember(id, host, tree);
                write_value(out, &value)
            }
        }
    })
}

fn write_value(out: *mut *mut c_char, value: &Value) -> FerrousCode {
    match serde_json::to_string(value) {
        // SAFETY: `out` is non-null and writable per the entry points' contracts.
        Ok(text) => unsafe { write_string(out, &text) },
        Err(error) => {
            set_last_error(format!(
                "could not serialise the plugin properties: {error}"
            ));
            FERROUS_E_ENGINE
        }
    }
}

#[allow(dead_code)]
const _: FerrousCode = FERROUS_OK;

#[cfg(test)]
mod tests {
    //! Unverified here: written without a compiler (see the patch notes for what did run).
    use super::*;
    use std::cell::RefCell;

    fn prop(name: &str, kind: PropertyKind) -> Property {
        Property {
            name: name.into(),
            description: format!("{name} label"),
            visible: true,
            enabled: true,
            kind,
        }
    }

    fn every_kind() -> Vec<Property> {
        vec![
            prop("flag", PropertyKind::Bool),
            prop(
                "width",
                PropertyKind::Int {
                    min: 0,
                    max: 4096,
                    step: 2,
                    suffix: "px".into(),
                },
            ),
            prop(
                "gain",
                PropertyKind::Float {
                    min: -1.5,
                    max: 1.5,
                    step: 0.25,
                    suffix: "dB".into(),
                },
            ),
            prop(
                "text",
                PropertyKind::Text {
                    multiline: true,
                    password: false,
                    info: false,
                },
            ),
            prop(
                "about",
                PropertyKind::Text {
                    multiline: false,
                    password: false,
                    info: true,
                },
            ),
            prop(
                "file",
                PropertyKind::Path {
                    filter: "Images (*.png)".into(),
                    directory: false,
                    save: true,
                },
            ),
            prop(
                "mode",
                PropertyKind::List {
                    items: vec![
                        ("Fast".into(), json!("fast")),
                        ("Slow".into(), json!(2)),
                        ("None".into(), Value::Null),
                    ],
                },
            ),
            prop("color", PropertyKind::Color { alpha: true }),
            prop("reload", PropertyKind::Button),
            prop("font", PropertyKind::Font),
            prop(
                "advanced",
                PropertyKind::Group {
                    properties: vec![prop("inner", PropertyKind::Bool)],
                },
            ),
            prop("weird", PropertyKind::Other { obs_type: 99 }),
        ]
    }

    /// A scripted host: `trees` are handed out one per `tree()` call (the last repeats), `press` can
    /// be made to fail, and every call is logged.
    struct Fake {
        trees: RefCell<Vec<Result<Tree, HostError>>>,
        press: RefCell<Result<(), HostError>>,
        log: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(trees: Vec<Result<Tree, HostError>>) -> Fake {
            Fake {
                trees: RefCell::new(trees),
                press: RefCell::new(Ok(())),
                log: RefCell::new(Vec::new()),
            }
        }
        fn calls(&self) -> Vec<String> {
            self.log.borrow().clone()
        }
    }

    impl PropertyHost for Fake {
        fn pid(&self) -> u32 {
            4242
        }
        fn epoch(&self) -> u64 {
            7
        }
        fn tree(&self) -> Result<Tree, HostError> {
            self.log.borrow_mut().push("tree".into());
            let mut t = self.trees.borrow_mut();
            if t.len() > 1 {
                t.remove(0)
            } else {
                match &t[0] {
                    Ok(tree) => Ok(tree.clone()),
                    Err(HostError::Timeout(s)) => Err(HostError::Timeout(s.clone())),
                    Err(HostError::Failed(s)) => Err(HostError::Failed(s.clone())),
                }
            }
        }
        fn press(&self, name: &str) -> Result<(), HostError> {
            self.log.borrow_mut().push(format!("press {name}"));
            match &*self.press.borrow() {
                Ok(()) => Ok(()),
                Err(HostError::Timeout(s)) => Err(HostError::Timeout(s.clone())),
                Err(HostError::Failed(s)) => Err(HostError::Failed(s.clone())),
            }
        }
    }

    fn tree(properties: Vec<Property>, settings: Value) -> Tree {
        Tree {
            properties,
            settings,
        }
    }

    fn done(c: Clicked) -> (Value, Option<Tree>) {
        match c {
            Clicked::Done(v, t) => (v, t),
            Clicked::Invalid(why) => panic!("expected a reply, got a refusal: {why}"),
        }
    }

    #[test]
    fn a_running_source_has_the_documented_shape() {
        let t = tree(every_kind(), json!({"flag": true, "hidden_key": "kept"}));
        let fake = Fake::new(vec![Ok(t)]);
        let (v, cached) = properties_value(Some(&fake));
        assert_eq!(v["ok"], true);
        assert_eq!(v["state"], "running");
        assert!(v["error"].is_null());
        assert_eq!(v["timed_out"], false);
        assert_eq!(v["host_pid"], 4242);
        assert_eq!(v["properties"].as_array().unwrap().len(), 12);
        // The host's settings object comes back whole, hidden keys included.
        assert_eq!(v["settings"]["hidden_key"], "kept");
        assert!(cached.is_some());
    }

    #[test]
    fn no_host_is_not_running_with_an_empty_form() {
        let (v, cached) = properties_value(None);
        assert_eq!(v["ok"], true);
        assert_eq!(v["state"], "not_running");
        assert_eq!(v["properties"], json!([]));
        assert_eq!(v["settings"], json!({}));
        assert!(v["error"].is_null() && v["host_pid"].is_null());
        assert!(cached.is_none());
    }

    #[test]
    fn a_timeout_is_an_error_that_says_it_was_silence() {
        let fake = Fake::new(vec![Err(HostError::Timeout(
            "the OBS plugin host didn't answer".into(),
        ))]);
        let (v, cached) = properties_value(Some(&fake));
        assert_eq!(v["ok"], false);
        assert_eq!(v["state"], "error");
        assert_eq!(v["timed_out"], true);
        assert_eq!(v["error"], "the OBS plugin host didn't answer");
        assert_eq!(v["host_pid"], 4242);
        assert!(cached.is_none());
    }

    #[test]
    fn a_refusal_from_the_host_is_an_error_but_not_a_timeout() {
        let fake = Fake::new(vec![Err(HostError::Failed("no source yet".into()))]);
        let (v, _) = properties_value(Some(&fake));
        assert_eq!(v["state"], "error");
        assert_eq!(v["timed_out"], false);
        assert_eq!(v["error"], "no source yet");
    }

    #[test]
    fn a_request_timeout_error_is_classified_as_a_timeout() {
        let e = host_error(anyhow::Error::new(RequestTimeout));
        assert!(matches!(e, HostError::Timeout(ref t) if t.contains("didn't answer")));
        let e = host_error(anyhow::anyhow!("no button x"));
        assert_eq!(e, HostError::Failed("no button x".into()));
    }

    #[test]
    fn every_kind_maps_with_every_field() {
        let list = every_kind();
        let j: Vec<Value> = list.iter().map(property_json).collect();
        let by = |n: &str| j.iter().find(|p| p["name"] == n).unwrap().clone();
        let kinds: Vec<&str> = j.iter().map(|p| p["kind"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "bool", "int", "float", "text", "text", "path", "list", "color", "button", "font",
                "group", "other"
            ]
        );
        for p in &j {
            for key in [
                "name",
                "description",
                "visible",
                "enabled",
                "readonly",
                "kind",
            ] {
                assert!(p.get(key).is_some(), "{p} lacks {key}");
            }
        }
        let w = by("width");
        assert_eq!(w["range"], json!({"min": 0, "max": 4096, "step": 2}));
        assert_eq!(w["suffix"], "px");
        let g = by("gain");
        assert_eq!(g["range"], json!({"min": -1.5, "max": 1.5, "step": 0.25}));
        assert_eq!(g["suffix"], "dB");
        let t = by("text");
        assert_eq!(t["multiline"], true);
        assert_eq!(t["password"], false);
        assert_eq!(t["readonly"], false);
        // An info text is a label: read-only.
        assert_eq!(by("about")["readonly"], true);
        let f = by("file");
        assert_eq!(f["filter"], "Images (*.png)");
        assert_eq!(f["save"], true);
        assert_eq!(f["directory"], false);
        // List values keep their types, including null.
        let items = by("mode")["items"].clone();
        assert_eq!(
            items,
            json!([
                {"name": "Fast", "value": "fast"},
                {"name": "Slow", "value": 2},
                {"name": "None", "value": null}
            ])
        );
        assert_eq!(by("color")["alpha"], true);
        assert_eq!(by("weird")["obs_type"], 99);
        // A group nests the same shape.
        let adv = by("advanced");
        assert_eq!(adv["properties"][0]["name"], "inner");
        assert_eq!(adv["properties"][0]["kind"], "bool");
    }

    #[test]
    fn visibility_and_enabled_survive() {
        let mut p = prop("hidden", PropertyKind::Bool);
        p.visible = false;
        p.enabled = false;
        let j = property_json(&p);
        assert_eq!(j["visible"], false);
        assert_eq!(j["enabled"], false);
    }

    fn button_tree(shown: bool) -> Tree {
        let mut extra = prop("extra", PropertyKind::Bool);
        extra.visible = shown;
        tree(
            vec![prop("toggle", PropertyKind::Button), extra],
            json!({"extra": false}),
        )
    }

    #[test]
    fn a_click_that_changes_visibility_is_updated_true_and_carries_the_new_tree() {
        let fake = Fake::new(vec![Ok(button_tree(true))]);
        // The shell was showing `extra` hidden; after the press the host shows it.
        let (v, cached) = done(click_value(Some(&fake), "toggle", Some(button_tree(false))));
        assert_eq!(v["updated"], true);
        assert_eq!(v["state"], "running");
        assert_eq!(v["properties"][1]["visible"], true);
        assert!(cached.is_some());
        // Cached `before`: one press and one fresh tree, nothing else.
        assert_eq!(fake.calls(), ["press toggle", "tree"]);
    }

    #[test]
    fn a_click_that_changes_nothing_is_updated_false() {
        let fake = Fake::new(vec![Ok(button_tree(true))]);
        let (v, _) = done(click_value(Some(&fake), "toggle", Some(button_tree(true))));
        assert_eq!(v["updated"], false);
        assert_eq!(v["ok"], true);
    }

    #[test]
    fn a_click_that_changes_only_a_setting_is_updated_true() {
        let mut after = button_tree(true);
        after.settings = json!({"extra": true});
        let fake = Fake::new(vec![Ok(after)]);
        let (v, _) = done(click_value(Some(&fake), "toggle", Some(button_tree(true))));
        assert_eq!(v["updated"], true);
        assert_eq!(v["settings"]["extra"], true);
    }

    #[test]
    fn without_a_cached_tree_the_click_fetches_one_first() {
        let fake = Fake::new(vec![Ok(button_tree(true)), Ok(button_tree(true))]);
        let (v, _) = done(click_value(Some(&fake), "toggle", None));
        assert_eq!(fake.calls(), ["tree", "press toggle", "tree"]);
        assert_eq!(v["updated"], false);
    }

    #[test]
    fn unknown_and_wrong_kind_names_are_refused_and_nothing_is_pressed() {
        let fake = Fake::new(vec![Ok(button_tree(true))]);
        for name in ["nope", "extra"] {
            match click_value(Some(&fake), name, None) {
                Clicked::Invalid(why) => assert!(why.contains(name), "{why}"),
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
        assert!(fake.calls().iter().all(|c| !c.starts_with("press")));
    }

    #[test]
    fn a_disabled_or_hidden_button_is_refused() {
        let mut off = button_tree(true);
        off.properties[0].enabled = false;
        let fake = Fake::new(vec![Ok(off)]);
        assert!(matches!(
            click_value(Some(&fake), "toggle", None),
            Clicked::Invalid(w) if w.contains("disabled")
        ));
        let mut hidden = button_tree(true);
        hidden.properties[0].visible = false;
        let fake = Fake::new(vec![Ok(hidden)]);
        assert!(matches!(
            click_value(Some(&fake), "toggle", None),
            Clicked::Invalid(w) if w.contains("not visible")
        ));
    }

    #[test]
    fn a_button_found_in_a_group_can_be_pressed() {
        let grouped = tree(
            vec![prop(
                "g",
                PropertyKind::Group {
                    properties: vec![prop("deep", PropertyKind::Button)],
                },
            )],
            json!({}),
        );
        let fake = Fake::new(vec![Ok(grouped)]);
        let (v, _) = done(click_value(Some(&fake), "deep", None));
        assert_eq!(v["state"], "running");
        assert!(fake.calls().contains(&"press deep".to_string()));
    }

    #[test]
    fn a_stale_cached_tree_is_refreshed_before_the_click_is_refused() {
        // The shell last saw no button; the host has one now.
        let stale = tree(vec![], json!({}));
        let fake = Fake::new(vec![Ok(button_tree(true))]);
        let (v, _) = done(click_value(Some(&fake), "toggle", Some(stale)));
        assert_eq!(v["state"], "running");
        assert_eq!(v["updated"], true);
        assert_eq!(fake.calls(), ["tree", "press toggle", "tree"]);
    }

    #[test]
    fn a_click_with_no_host_is_not_running_and_not_updated() {
        let (v, cached) = done(click_value(None, "toggle", None));
        assert_eq!(v["state"], "not_running");
        assert_eq!(v["updated"], false);
        assert!(cached.is_none());
    }

    #[test]
    fn a_press_that_times_out_is_an_error_and_not_updated() {
        let fake = Fake::new(vec![Ok(button_tree(true))]);
        *fake.press.borrow_mut() = Err(HostError::Timeout("silent".into()));
        let (v, cached) = done(click_value(Some(&fake), "toggle", None));
        assert_eq!(v["state"], "error");
        assert_eq!(v["timed_out"], true);
        assert_eq!(v["updated"], false);
        assert!(cached.is_none());
    }

    #[test]
    fn a_tree_that_fails_after_the_press_is_an_error() {
        let fake = Fake::new(vec![
            Ok(button_tree(true)),
            Err(HostError::Failed("gone".into())),
        ]);
        let (v, _) = done(click_value(Some(&fake), "toggle", None));
        assert_eq!(v["state"], "error");
        assert_eq!(v["error"], "gone");
    }

    #[test]
    fn the_cache_is_per_item_and_per_host() {
        let fake = Fake::new(vec![Ok(button_tree(true))]);
        remember(9_001, Some(&fake), Some(button_tree(true)));
        assert!(recall(9_001, &fake).is_some());
        assert!(recall(9_002, &fake).is_none());
        // A different host process (another epoch) never reads this host's tree.
        struct Other;
        impl PropertyHost for Other {
            fn pid(&self) -> u32 {
                1
            }
            fn epoch(&self) -> u64 {
                8
            }
            fn tree(&self) -> Result<Tree, HostError> {
                unreachable!()
            }
            fn press(&self, _: &str) -> Result<(), HostError> {
                unreachable!()
            }
        }
        assert!(recall(9_001, &Other).is_none());
        remember(9_001, None, None);
        assert!(recall(9_001, &fake).is_none());
    }

    #[test]
    fn null_arguments_are_invalid_and_write_nothing() {
        let mut out: *mut c_char = std::ptr::null_mut();
        // SAFETY: a null handle is the case under test; `out` is writable.
        let code = unsafe { ferrous_obs_properties_json(std::ptr::null_mut(), 1, &mut out) };
        assert_eq!(code, FERROUS_E_INVALID);
        assert!(out.is_null());
        let name = c"toggle";
        // SAFETY: a null handle is the case under test; `name` is NUL-terminated.
        let code =
            unsafe { ferrous_obs_click_property(std::ptr::null_mut(), 1, name.as_ptr(), &mut out) };
        assert_eq!(code, FERROUS_E_INVALID);
        assert!(out.is_null());
    }
}
