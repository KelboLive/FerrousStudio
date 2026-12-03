//! Startup timing marks, enabled by `FERROUS_STARTUP_LOG=1`.
//!
//! A launch is four moments, not one number: the window appearing, the first update, the first
//! frame reaching the screen, and the app being ready (engine started, profile loaded). This module
//! records each once and writes a single `[startup]` line when the first frame is on screen.
//!
//! When the variable is unset or `0`, every mark is a cached bool check and a branch: no clock
//! reads, no allocation, no logging.

use std::sync::OnceLock;
use std::time::Instant;

static ENABLED: OnceLock<bool> = OnceLock::new();
static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static WINDOW_SHOWN: OnceLock<Instant> = OnceLock::new();
static APP_READY: OnceLock<Instant> = OnceLock::new();
static FIRST_UPDATE: OnceLock<Instant> = OnceLock::new();
static FIRST_FRAME: OnceLock<Instant> = OnceLock::new();
static FIRST_PRESENT: OnceLock<Instant> = OnceLock::new();
static LOGGED: OnceLock<()> = OnceLock::new();

fn env_on(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty() && v != "0")
}

/// Caches the flag and records the process start. Call first thing in `main`.
pub fn init() {
    ENABLED.get_or_init(|| env_on("FERROUS_STARTUP_LOG"));
    PROCESS_START.get_or_init(Instant::now);
}

/// Whether startup marks are being recorded (a cached check).
pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| env_on("FERROUS_STARTUP_LOG"))
}

fn process_start() -> Instant {
    *PROCESS_START.get_or_init(Instant::now)
}

fn since(start: Instant, now: Instant) -> f64 {
    now.saturating_duration_since(start).as_secs_f64() * 1000.0
}

/// The window has been created and is about to be shown (the app creator runs after eframe has
/// built it).
pub fn window_shown() {
    if enabled() {
        WINDOW_SHOWN.get_or_init(Instant::now);
    }
}

/// `FerrousApp::new` has finished: profile, collection, engine and layout are ready.
pub fn app_ready() {
    if enabled() {
        APP_READY.get_or_init(Instant::now);
    }
}

/// First `update` pass. A second pass here means the first frame was presented by eframe.
pub fn begin_frame() {
    if !enabled() {
        return;
    }
    let now = Instant::now();
    if FIRST_UPDATE.set(now).is_ok() {
        // This is the first update pass.
        return;
    }
    if FIRST_FRAME.get().is_some() && FIRST_PRESENT.set(now).is_ok() {
        log_once(now);
    }
}

/// End of the first `update` pass, with its paint work submitted. Ask for one more pass (only
/// while measuring) so the present mark above is observable.
pub fn end_frame(ctx: &eframe::egui::Context) {
    if !enabled() {
        return;
    }
    if FIRST_FRAME.set(Instant::now()).is_ok() {
        ctx.request_repaint();
    }
}

fn log_once(now: Instant) {
    if LOGGED.set(()).is_err() {
        return;
    }
    let start = process_start();
    let window = WINDOW_SHOWN.get().copied();
    let ready = APP_READY.get().copied();
    let update = FIRST_UPDATE.get().copied();
    let frame = FIRST_FRAME.get().copied();
    let at = |mark: Option<Instant>| mark.map(|t| since(start, t)).unwrap_or(f64::NAN);
    let step = |a: Option<Instant>, b: Option<Instant>| match (a, b) {
        (Some(a), Some(b)) => since(a, b),
        _ => f64::NAN,
    };
    log::info!(
        "[startup] process->window {:.0} ms; window->app ready {:.0} ms; app ready->first update {:.0} ms; first update {:.0} ms; first frame presented {:.0} ms (process); marks: window {:.0} ms, app ready {:.0} ms, first update {:.0} ms, first frame {:.0} ms, presented {:.0} ms",
        at(window),
        step(window, ready),
        step(ready, update),
        step(update, frame),
        since(start, now),
        at(window),
        at(ready),
        at(update),
        at(frame),
        since(start, now),
    );
}
