//! `Host::request` is one atomic request/reply pair: concurrent callers each get their own reply, and
//! a request that times out does not make the next caller read the stale reply.
//!
//! The test binary doubles as the host (like `crates/ferrous-engine/tests/obs_recovery_e2e.rs`): spawned
//! with `FERROUS_TEST_OBS_HOST=1` it speaks the real JSON-line protocol from
//! `crates/ferrous-obs/src/protocol.rs` and scripts the cases the tests need — echo a tag back so a
//! swapped reply is visible, delay a reply past the 10 s timeout, exit without answering, and report
//! the `Create{name}` it was asked for.
//!
//! Run with `cargo test -p ferrous-obs --test host_requests -- --nocapture`.

use std::io::{BufRead, Write};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use ferrous_obs::protocol::{Command_, Property, PropertyKind, Reply, TypeInfo};
use ferrous_obs::{Host, DEFAULT_SOURCE_NAME};

const FAKE_ENV: &str = "FERROUS_TEST_OBS_HOST";
/// Callers issuing requests at once in the concurrency check.
const THREADS: u32 = 8;
/// Requests per caller.
const ITERS: usize = 100;

/// A check: named, and either passes or says what went wrong.
type Check = fn() -> Result<(), String>;

fn main() {
    // `cargo nextest` enumerates a test binary with `--list` and parses "<name>: test" lines. This
    // binary has its own runner (`harness = false`) and doubles as the fake host, so answer the list
    // protocol or nextest fails to build the whole test list and CI runs nothing. nextest skips
    // custom-harness binaries after listing; the checks still run under `cargo test -p ferrous-obs
    // --test host_requests`. See ROADMAP-NEXT.md.
    if std::env::args().any(|a| a == "--list") {
        println!("host_requests: test");
        return;
    }
    if std::env::var_os(FAKE_ENV).is_some() {
        fake_host();
        return;
    }
    let exe = std::env::current_exe().expect("the test binary");
    let dir = std::env::temp_dir().join(format!("ferrous-obs-requests-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    // `Host::spawn` needs both a host binary and an OBS directory; the fake host ignores the latter.
    std::env::set_var("FERROUS_OBS_HOST", &exe);
    std::env::set_var("FERROUS_OBS_DIR", &dir);
    std::env::set_var(FAKE_ENV, "1");

    let checks: &[(&str, Check)] = &[
        (
            "concurrent callers get their own replies",
            concurrent_requests,
        ),
        ("timeout then a fresh request", timeout_then_fresh),
        ("host dies mid-request", host_dies_mid_request),
        ("Create carries the caller's name", create_carries_name),
        // The checks below cover the source-type scan. Unverified here (written without a compiler).
        ("type list: shape and version", types_shape),
        ("type list: empty", types_empty),
        ("type list: duplicate names and ids", types_duplicates),
        (
            "type list: an old host's error is reported",
            types_old_host_error,
        ),
        (
            "type list: a host that never answers times out",
            types_timeout,
        ),
        ("type list: a missing host is not_found", types_host_missing),
        // The checks below cover the properties form and button clicks. Unverified here (written
        // without a compiler); they drive the same protocol the ferrous-ffi properties calls use.
        ("properties: the whole tree comes back", props_tree),
        (
            "properties: a button changes what is visible",
            props_click_changes_visibility,
        ),
        (
            "properties: a settings patch keeps hidden keys",
            props_patch_keeps_hidden,
        ),
        (
            "properties: a silent host is a typed timeout",
            props_timeout,
        ),
        (
            "properties: a refused button is the host's text",
            props_unknown_button,
        ),
    ];
    let mut failures = 0usize;
    println!("ferrous-obs: Host::request");
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("  PASS  {name}"),
            Err(e) => {
                failures += 1;
                println!("  FAIL  {name}: {e}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    if failures > 0 {
        eprintln!("{failures} check(s) failed");
        std::process::exit(1);
    }
    println!("all checks passed");
}

// ---------------------------------------------------------------------------------------------------
// The stand-in host (this binary, spawned as ferrous-obs-host)
// ---------------------------------------------------------------------------------------------------

fn fake_host() {
    let mut out = std::io::stdout().lock();
    let ready = Reply::Ready {
        version: "30.0.0-test".into(),
    };
    let _ = writeln!(out, "{}", serde_json::to_string(&ready).unwrap());
    let _ = out.flush();
    let mut created_name = String::new();
    // The form's state for the properties checks: whether the advanced group's field is shown (a
    // button flips it) and the settings object, which `Update` patches the way libobs does.
    let mut shown = false;
    let mut current = serde_json::json!({ "color": 4278190335u64, "hidden_key": "keep me" });
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(cmd) = serde_json::from_str::<Command_>(&line) else {
            continue;
        };
        let reply = match cmd {
            Command_::List => match std::env::var("FERROUS_TEST_LIST").as_deref() {
                // An old or broken host: it answers, but with an error, not a list.
                Ok("error") => Reply::Error {
                    message: "bad command: unknown variant `list`".into(),
                },
                // A host that takes longer than the request timeout.
                Ok("slow") => {
                    std::thread::sleep(Duration::from_millis(10_400));
                    Reply::Types {
                        inputs: Vec::new(),
                        filters: Vec::new(),
                    }
                }
                Ok("empty") => Reply::Types {
                    inputs: Vec::new(),
                    filters: Vec::new(),
                },
                // Two types that share a display name, and one id repeated.
                Ok("dups") => Reply::Types {
                    inputs: vec![
                        test_type("a.one", "Browser", true),
                        test_type("a.two", "Browser", true),
                        test_type("a.one", "Browser again", true),
                    ],
                    filters: Vec::new(),
                },
                _ => Reply::Types {
                    inputs: vec![test_type("test.input", "Test Input", true)],
                    filters: Vec::new(),
                },
            },
            Command_::Create { name, epoch, .. } => {
                created_name = name;
                Reply::Created {
                    width: 2,
                    height: 2,
                    source_id: epoch,
                }
            }
            Command_::Properties => match std::env::var("FERROUS_TEST_PROPS").as_deref() {
                // A host that takes longer than the request timeout.
                Ok("slow") => {
                    std::thread::sleep(Duration::from_millis(10_400));
                    Reply::Properties {
                        properties: Vec::new(),
                        settings: serde_json::json!({}),
                    }
                }
                Ok("tree") => {
                    let mut settings = current.clone();
                    settings["shown"] = serde_json::json!(shown);
                    Reply::Properties {
                        properties: test_tree(shown),
                        settings,
                    }
                }
                _ => Reply::Properties {
                    properties: Vec::new(),
                    settings: serde_json::json!({ "created_name": created_name }),
                },
            },
            Command_::Update { settings } if std::env::var_os("FERROUS_TEST_PROPS").is_some() => {
                // libobs applies an update as a patch: keys it doesn't carry keep their values.
                if let (Some(cur), Some(patch)) = (current.as_object_mut(), settings.as_object()) {
                    for (k, v) in patch {
                        cur.insert(k.clone(), v.clone());
                    }
                }
                Reply::Ok
            }
            Command_::Update { settings } => {
                // A host that dies without answering: the caller must get an error, not a stale reply.
                if settings
                    .get("die")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                {
                    std::process::exit(3);
                }
                // A slow reply, to produce the timeout the tests exercise.
                let delay = settings
                    .get("delay_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                if delay > 0 {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                // Echo the caller's tag, so a reply handed to the wrong caller is detectable.
                Reply::Properties {
                    properties: Vec::new(),
                    settings,
                }
            }
            Command_::Click { property } if std::env::var_os("FERROUS_TEST_PROPS").is_some() => {
                if property == "toggle" {
                    shown = !shown;
                    Reply::Ok
                } else {
                    Reply::Error {
                        message: format!("no button {property}"),
                    }
                }
            }
            Command_::Click { .. } => Reply::Ok,
            Command_::Quit => break,
        };
        if writeln!(out, "{}", serde_json::to_string(&reply).unwrap()).is_err() {
            break;
        }
        let _ = out.flush();
    }
    std::process::exit(0);
}

/// A tree with a group, a hidden field, a disabled field, a colour, a list and a button; `shown`
/// is the visibility of the field the button reveals.
fn test_tree(shown: bool) -> Vec<Property> {
    let p = |name: &str, visible: bool, enabled: bool, kind: PropertyKind| Property {
        name: name.into(),
        description: format!("{name} label"),
        visible,
        enabled,
        kind,
    };
    vec![
        p("color", true, true, PropertyKind::Color { alpha: true }),
        p(
            "mode",
            true,
            true,
            PropertyKind::List {
                items: vec![("Fast".into(), serde_json::json!("fast"))],
            },
        ),
        p("locked", true, false, PropertyKind::Bool),
        p("toggle", true, true, PropertyKind::Button),
        p(
            "advanced",
            true,
            true,
            PropertyKind::Group {
                properties: vec![p("extra", shown, true, PropertyKind::Bool)],
            },
        ),
    ]
}

fn test_type(id: &str, name: &str, video: bool) -> TypeInfo {
    TypeInfo {
        id: id.into(),
        name: name.into(),
        video,
        audio: !video,
        output_flags: if video { 1 } else { 2 },
    }
}

// ---------------------------------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------------------------------

/// Every reply on the shared channel belongs to the caller that asked for it, asserted by echoing a
/// per-request tag. All callers start on one barrier and then issue requests as fast as the host
/// answers, so on the unsynchronised write-then-wait the host's in-order replies reach whichever
/// thread got to the shared receiver first, not the thread that asked.
///
/// No per-round barrier: it would strand the other callers if one of them failed, hiding the failure
/// behind a hang.
fn concurrent_requests() -> Result<(), String> {
    let host = Host::spawn(None).map_err(|e| format!("spawn: {e:#}"))?;
    let barrier = Arc::new(Barrier::new(THREADS as usize));
    let mut threads = Vec::new();
    for thread in 0..THREADS {
        let host = host.clone();
        let barrier = barrier.clone();
        threads.push(std::thread::spawn(move || -> Result<usize, String> {
            barrier.wait();
            for seq in 0..ITERS {
                let tag = format!("{thread}-{seq}");
                // A different delay per caller keeps the host's replies from all landing at once.
                let delay_ms = (u64::from(thread) * 7 + seq as u64) % 4;
                let r = host
                    .request(&Command_::Update {
                        settings: serde_json::json!({ "tag": tag, "delay_ms": delay_ms }),
                    })
                    .map_err(|e| format!("request {tag}: {e:#}"))?;
                match r {
                    Reply::Properties { settings, .. } => {
                        let got = settings["tag"].as_str().unwrap_or("<none>");
                        if got != tag {
                            return Err(format!(
                                "request {tag} received reply {got}: a reply was swapped"
                            ));
                        }
                    }
                    other => {
                        return Err(format!("request {tag}: unexpected reply {other:?}"));
                    }
                }
            }
            Ok(ITERS)
        }));
    }
    let mut answered = 0usize;
    for t in threads {
        answered += t.join().map_err(|_| "a requester panicked".to_string())??;
    }
    let expected = ITERS * THREADS as usize;
    if answered != expected {
        return Err(format!("{answered} replies, expected {expected}"));
    }
    Ok(())
}

/// A request past the timeout fails; its reply arrives afterwards and must be discarded rather than
/// handed to the next caller.
fn timeout_then_fresh() -> Result<(), String> {
    let host = Host::spawn(None).map_err(|e| format!("spawn: {e:#}"))?;
    let t = Instant::now();
    let err = host
        .request(&Command_::Update {
            // Past `REQUEST_TIMEOUT` (10 s) but soon enough that the late reply reaches the next
            // exchange while it is waiting.
            settings: serde_json::json!({ "tag": "slow", "delay_ms": 10_400 }),
        })
        .expect_err("a request past the timeout must fail");
    let waited = t.elapsed();
    if waited < Duration::from_secs(10) {
        return Err(format!("the timeout fired after only {waited:?}"));
    }
    if !err.to_string().contains("didn't answer") {
        return Err(format!("unexpected timeout error: {err:#}"));
    }
    let expect = |tag: &str| -> Result<(), String> {
        let r = host
            .request(&Command_::Update {
                settings: serde_json::json!({ "tag": tag, "delay_ms": 0 }),
            })
            .map_err(|e| format!("request {tag}: {e:#}"))?;
        match r {
            Reply::Properties { settings, .. } => {
                let got = settings["tag"].as_str().unwrap_or("<none>");
                if got == tag {
                    Ok(())
                } else {
                    Err(format!(
                        "request {tag} received reply {got}: a stale reply was read"
                    ))
                }
            }
            other => Err(format!("request {tag}: unexpected reply {other:?}")),
        }
    };
    // The late "slow" reply is still on its way and is discarded here, then "fresh" is answered.
    expect("fresh")?;
    // The exchange is fully in sync again: the stale count was decremented exactly once.
    expect("after")?;
    Ok(())
}

/// A host that exits while a request is in flight fails that request at once (the reader thread sees
/// EOF) and reports itself dead, which is what the engine's M1 backoff keys off.
fn host_dies_mid_request() -> Result<(), String> {
    let host = Host::spawn(None).map_err(|e| format!("spawn: {e:#}"))?;
    let t = Instant::now();
    let err = host
        .request(&Command_::Update {
            settings: serde_json::json!({ "die": true }),
        })
        .expect_err("a request to a host that exits must fail");
    let waited = t.elapsed();
    if waited >= Duration::from_secs(10) {
        return Err(format!(
            "the error took {waited:?}: EOF should fail the request at once, not at the timeout"
        ));
    }
    if !err.to_string().contains("didn't answer") {
        return Err(format!("unexpected error: {err:#}"));
    }
    if host.is_alive() {
        return Err("a host that exited reports itself alive".into());
    }
    if host
        .request(&Command_::Click {
            property: "x".into(),
        })
        .is_ok()
    {
        return Err("a request to a dead host succeeded".into());
    }
    Ok(())
}

/// The name the caller asks for reaches the host (`Create{name}`); the pre-name default still works.
fn create_carries_name() -> Result<(), String> {
    let source = ferrous_obs::ObsSource::start_named("test.input", "My Source", "{}", None)
        .map_err(|e| format!("start_named: {e:#}"))?;
    let (_, settings) = source
        .host
        .properties()
        .map_err(|e| format!("properties: {e:#}"))?;
    let got = settings["created_name"].as_str().unwrap_or("<none>");
    if got != "My Source" {
        return Err(format!("the host was asked for {got:?}, not \"My Source\""));
    }
    drop(source);

    let source = ferrous_obs::ObsSource::start("test.input", "{}", None)
        .map_err(|e| format!("start: {e:#}"))?;
    let (_, settings) = source
        .host
        .properties()
        .map_err(|e| format!("properties: {e:#}"))?;
    let got = settings["created_name"].as_str().unwrap_or("<none>");
    if got != DEFAULT_SOURCE_NAME {
        return Err(format!(
            "the default start asked for {got:?}, not {DEFAULT_SOURCE_NAME:?}"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// Source-type scan (`ferrous_obs::scan`)
// ---------------------------------------------------------------------------------------------------

/// Runs `scan()` with the fake host told how to answer `List`. The variable is process-wide and the
/// checks run one after another, so it is set and cleared around each scan.
fn scan_with(mode: Option<&str>) -> ferrous_obs::Scan {
    match mode {
        Some(m) => std::env::set_var("FERROUS_TEST_LIST", m),
        None => std::env::remove_var("FERROUS_TEST_LIST"),
    }
    let scan = ferrous_obs::scan();
    std::env::remove_var("FERROUS_TEST_LIST");
    scan
}

fn types_shape() -> Result<(), String> {
    let scan = scan_with(None);
    if scan.state != ferrous_obs::HostState::Ready {
        return Err(format!("state {:?}: {:?}", scan.state, scan.message));
    }
    if scan.version.as_deref() != Some("30.0.0-test") {
        return Err(format!("version {:?}", scan.version));
    }
    let [t] = scan.types.as_slice() else {
        return Err(format!("{} types, expected 1", scan.types.len()));
    };
    if t.id != "test.input" || !t.video || t.audio || t.output_flags != 1 || t.duplicate_name {
        return Err(format!("unexpected type {t:?}"));
    }
    Ok(())
}

fn types_empty() -> Result<(), String> {
    let scan = scan_with(Some("empty"));
    if scan.state != ferrous_obs::HostState::Ready || !scan.types.is_empty() {
        return Err(format!("expected ready with no types, got {scan:?}"));
    }
    Ok(())
}

fn types_duplicates() -> Result<(), String> {
    let scan = scan_with(Some("dups"));
    if scan.types.len() != 2 {
        return Err(format!(
            "expected the repeated id dropped (2 types), got {:?}",
            scan.types
        ));
    }
    if !scan.types.iter().all(|t| t.duplicate_name) {
        return Err(format!("the shared name was not marked: {:?}", scan.types));
    }
    Ok(())
}

fn types_old_host_error() -> Result<(), String> {
    let t = Instant::now();
    let scan = scan_with(Some("error"));
    if scan.state != ferrous_obs::HostState::Error
        || scan.reason != Some(ferrous_obs::Reason::ListFailed)
    {
        return Err(format!("expected error/list_failed, got {scan:?}"));
    }
    if !scan
        .message
        .as_deref()
        .unwrap_or("")
        .contains("bad command")
    {
        return Err(format!("the host's text was lost: {:?}", scan.message));
    }
    if t.elapsed() >= Duration::from_secs(5) {
        return Err(format!(
            "an error reply took {:?}: it must not wait for the timeout",
            t.elapsed()
        ));
    }
    Ok(())
}

fn types_timeout() -> Result<(), String> {
    let t = Instant::now();
    let scan = scan_with(Some("slow"));
    if scan.state != ferrous_obs::HostState::Error
        || scan.reason != Some(ferrous_obs::Reason::Timeout)
    {
        return Err(format!("expected error/timeout, got {scan:?}"));
    }
    if t.elapsed() < Duration::from_secs(10) {
        return Err(format!("timed out after only {:?}", t.elapsed()));
    }
    Ok(())
}

fn types_host_missing() -> Result<(), String> {
    let saved = std::env::var_os("FERROUS_OBS_HOST");
    std::env::set_var("FERROUS_OBS_HOST", "definitely-not-a-real-host-binary");
    let scan = ferrous_obs::scan();
    match saved {
        Some(v) => std::env::set_var("FERROUS_OBS_HOST", v),
        None => std::env::remove_var("FERROUS_OBS_HOST"),
    }
    if scan.state != ferrous_obs::HostState::NotFound
        || scan.reason != Some(ferrous_obs::Reason::HostMissing)
    {
        return Err(format!("expected not_found/host_missing, got {scan:?}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// Properties form and clicks
// ---------------------------------------------------------------------------------------------------

/// Starts a host whose `Properties` answers with [`test_tree`] (mode `tree`) or never in time (`slow`).
fn props_host(mode: &str) -> Result<Arc<Host>, String> {
    std::env::set_var("FERROUS_TEST_PROPS", mode);
    let host = Host::spawn(None);
    std::env::remove_var("FERROUS_TEST_PROPS");
    host.map_err(|e| format!("spawn: {e:#}"))
}

fn props_tree() -> Result<(), String> {
    let host = props_host("tree")?;
    let (props, settings) = host
        .properties()
        .map_err(|e| format!("properties: {e:#}"))?;
    if props != test_tree(false) {
        return Err(format!("the tree changed on the way: {props:?}"));
    }
    if settings["hidden_key"] != "keep me" || settings["color"] != 4278190335u64 {
        return Err(format!("settings lost keys: {settings}"));
    }
    Ok(())
}

fn props_click_changes_visibility() -> Result<(), String> {
    let host = props_host("tree")?;
    let (before, _) = host.properties().map_err(|e| format!("before: {e:#}"))?;
    host.click("toggle").map_err(|e| format!("click: {e:#}"))?;
    let (after, settings) = host.properties().map_err(|e| format!("after: {e:#}"))?;
    if before == after {
        return Err("a click that reveals a field changed nothing".into());
    }
    if after != test_tree(true) {
        return Err(format!("the revealed tree is wrong: {after:?}"));
    }
    if settings["shown"] != true {
        return Err(format!("the settings did not follow the click: {settings}"));
    }
    Ok(())
}

/// A patch carrying one key leaves the others, which is what the engine relies on when a form sends
/// only what it shows.
fn props_patch_keeps_hidden() -> Result<(), String> {
    let host = props_host("tree")?;
    host.update(&serde_json::json!({ "color": 5 }))
        .map_err(|e| format!("update: {e:#}"))?;
    let (_, settings) = host
        .properties()
        .map_err(|e| format!("properties: {e:#}"))?;
    if settings["color"] != 5 || settings["hidden_key"] != "keep me" {
        return Err(format!("the patch rebuilt the object: {settings}"));
    }
    Ok(())
}

fn props_timeout() -> Result<(), String> {
    let host = props_host("slow")?;
    let t = Instant::now();
    let err = host
        .properties()
        .err()
        .ok_or("a silent host answered a properties request")?;
    if t.elapsed() < Duration::from_secs(10) {
        return Err(format!("timed out after only {:?}", t.elapsed()));
    }
    if err.downcast_ref::<ferrous_obs::RequestTimeout>().is_none() {
        return Err(format!("the timeout is not typed: {err:#}"));
    }
    if !err.to_string().contains("didn't answer") {
        return Err(format!("the timeout text changed: {err:#}"));
    }
    Ok(())
}

fn props_unknown_button() -> Result<(), String> {
    let host = props_host("tree")?;
    let err = host
        .click("nope")
        .err()
        .ok_or("the host pressed a button that does not exist")?;
    if err.downcast_ref::<ferrous_obs::RequestTimeout>().is_some() {
        return Err("a refusal was reported as a timeout".into());
    }
    if !err.to_string().contains("no button nope") {
        return Err(format!("the host's text was lost: {err:#}"));
    }
    Ok(())
}
