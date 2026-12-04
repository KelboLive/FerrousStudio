//! C ABI over `ferrous-vst3` for the Qt shell.
//!
//! Lists VST3 plugins, loads one, exposes its parameters and programs, and embeds its editor
//! in a window the caller owns.
//!
//! # Threading (GUI-thread affinity)
//! - `ferrous_vst3_scan_json` / `ferrous_vst3_scan_ex_json` and the string/error helpers may run
//!   on any thread. A scan loads only the bundles that changed since the last one (unchanged
//!   bundles come from the on-disk scan cache), but still loads plugin binaries into this
//!   process: run it on a worker thread, ideally in a helper process.
//! - `ferrous_vst3_editor_*` calls **must** all run on the thread that owns the parent window
//!   (the Qt GUI thread): VST3 views are created, attached, resized and removed there. The
//!   resize callback is invoked on that same thread, from inside a call into the plugin.
//! - Every other plugin call (`params`, `set_param`, `programs`, `save_state`) is serialised
//!   by an internal lock and is safe from any single thread at a time; plugins expect the
//!   GUI thread for parameter edits, so prefer it.
//! - Do not call `ferrous_vst3_editor_close` or `ferrous_vst3_plugin_destroy` from inside the
//!   resize callback.
//!
//! # Ownership
//! - `FerrousVst3Plugin*` comes from [`ferrous_vst3_plugin_load`] and is released exactly once
//!   by [`ferrous_vst3_plugin_destroy`] (null is accepted). Destroying it closes its editor
//!   first, so the window may be destroyed before or after, but not while a call is running.
//! - Every `char*` this ABI returns is Rust-allocated: free it with
//!   [`ferrous_vst3_string_free`] and nothing else. Every `const char*` passed in is borrowed
//!   for the call only.
//!
//! # Errors
//! Fallible calls return a [`FerrousVst3Code`]. The message for the failing call is available
//! from [`ferrous_vst3_last_error`] (thread-local, cleared by the next fallible call).
//! A Rust panic never crosses the boundary: it becomes `FERROUS_VST3_E_PANIC`.
//!
//! # Units
//! Editor sizes are in **device pixels** (what Win32 `SetWindowPos` uses). To size a Qt
//! widget, divide by `devicePixelRatio`.

#![deny(unsafe_op_in_unsafe_fn)]
// The ABI functions are `unsafe extern "C"` and document their pointer contracts.
#![allow(clippy::missing_safety_doc)]

mod editor;
mod error;
mod programs;
mod strings;

use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};

use ferrous_vst3::Plugin;
use parking_lot::Mutex;
use serde::Serialize;

use editor::Editor;
use error::{fail, guard, guard_value};
pub use error::{
    FerrousVst3Code, FERROUS_VST3_ABI_VERSION, FERROUS_VST3_E_EDITOR, FERROUS_VST3_E_INVALID,
    FERROUS_VST3_E_LOAD, FERROUS_VST3_E_NOT_FOUND, FERROUS_VST3_E_PANIC, FERROUS_VST3_E_STATE,
    FERROUS_VST3_E_UNSUPPORTED, FERROUS_VST3_OK,
};
use strings::{input_str, write_json, write_string};

/// A loaded plugin instance. Opaque to C.
pub struct FerrousVst3Plugin {
    // Declared first so it drops first: the view must go before the plugin's library.
    editor: Mutex<Option<Editor>>,
    plugin: Mutex<Plugin>,
}

/// Called when the plugin asks for a new editor size (device pixels), on the GUI thread, from
/// inside a call into the plugin. Resize the parent window to it. Must not unwind or call
/// `ferrous_vst3_editor_close` / `ferrous_vst3_plugin_destroy`.
pub type FerrousVst3ResizeFn =
    Option<unsafe extern "C" fn(user: *mut c_void, width: i32, height: i32)>;

/// A size in device pixels.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FerrousVst3Size {
    pub width: i32,
    pub height: i32,
}

/// ABI generation, `0x00010000` for this header. Compare at startup and refuse a mismatch.
#[no_mangle]
pub extern "C" fn ferrous_vst3_abi_version() -> u32 {
    FERROUS_VST3_ABI_VERSION
}

/// Static, NUL-terminated version line. Valid for the process lifetime; do **not** free it.
#[no_mangle]
pub extern "C" fn ferrous_vst3_version_string() -> *const c_char {
    concat!(
        "ferrous-vst3-ffi ",
        env!("CARGO_PKG_VERSION"),
        " (ABI 1.0)\0"
    )
    .as_ptr()
    .cast()
}

/// Releases a string returned by this ABI. Null is accepted.
///
/// # Safety
/// `s` must be null or a pointer returned by this library that was not freed yet.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_string_free(s: *mut c_char) {
    if s.is_null() {
        return;
    }
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: per the contract, `s` came from `CString::into_raw` in this library.
        drop(unsafe { std::ffi::CString::from_raw(s) });
    });
}

/// The calling thread's last error message, or null if there is none. Free with
/// [`ferrous_vst3_string_free`].
#[no_mangle]
pub extern "C" fn ferrous_vst3_last_error() -> *mut c_char {
    guard_value(std::ptr::null_mut(), || {
        match error::last_error_message().and_then(|m| std::ffi::CString::new(m).ok()) {
            Some(c) => c.into_raw(),
            None => std::ptr::null_mut(),
        }
    })
}

// ------------------------------------------------------------------ enumeration

#[derive(Serialize)]
struct ScanResult {
    plugins: Vec<ferrous_vst3::ClassInfo>,
    errors: Vec<ferrous_vst3::ScanIssue>,
    /// Bundles published from the cache without loading the module.
    cached: usize,
    /// Bundles loaded on this run.
    loaded: usize,
    /// Bundles found under the folders (the progress total).
    total: usize,
    /// `true` when the cancel callback stopped the scan: `plugins` is a prefix of a full scan.
    cancelled: bool,
    elapsed_ms: f64,
}

impl From<ferrous_vst3::ScanReport> for ScanResult {
    fn from(report: ferrous_vst3::ScanReport) -> Self {
        Self {
            plugins: report.classes,
            errors: report.errors,
            cached: report.cached,
            loaded: report.loaded,
            total: report.bundles,
            cancelled: report.cancelled,
            elapsed_ms: report.elapsed.as_secs_f64() * 1000.0,
        }
    }
}

/// Called on the scanning thread before the first bundle and after each one, with the number of
/// bundles finished and found. Do not call back into this library from it, and do not unwind.
pub type FerrousVst3ScanProgressFn =
    Option<unsafe extern "C" fn(user: *mut c_void, scanned: u32, total: u32)>;

/// Polled on the scanning thread **before each bundle** (never inside a load, which cannot be
/// interrupted safely). Return non-zero to stop; the scan then returns what it finished. Do not
/// call back into this library from it, and do not unwind.
pub type FerrousVst3ScanCancelFn = Option<unsafe extern "C" fn(user: *mut c_void) -> i32>;

fn search_dirs(search_paths_json: *const c_char) -> Result<Vec<PathBuf>, FerrousVst3Code> {
    if search_paths_json.is_null() {
        return Ok(ferrous_vst3::default_search_paths());
    }
    // SAFETY: caller contract.
    let text = unsafe { input_str(search_paths_json) }?;
    serde_json::from_str::<Vec<PathBuf>>(text).map_err(|e| {
        fail(
            FERROUS_VST3_E_INVALID,
            format!("search paths must be a JSON array of strings: {e}"),
        )
    })
}

/// # Safety
/// Forwards the pointer/callback contracts of [`ferrous_vst3_scan_ex_json`]; `out` must be
/// writable.
#[allow(clippy::too_many_arguments)]
unsafe fn scan_impl(
    search_paths_json: *const c_char,
    cache_path: *const c_char,
    use_cache: bool,
    on_progress: FerrousVst3ScanProgressFn,
    progress_user: *mut c_void,
    should_cancel: FerrousVst3ScanCancelFn,
    cancel_user: *mut c_void,
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    let dirs = match search_dirs(search_paths_json) {
        Ok(dirs) => dirs,
        Err(code) => return code,
    };
    let mut options = ferrous_vst3::ScanOptions {
        use_cache,
        ..ferrous_vst3::ScanOptions::default()
    };
    if !cache_path.is_null() {
        // SAFETY: caller contract.
        let text = match unsafe { input_str(cache_path) } {
            Ok(t) => t,
            Err(code) => return code,
        };
        if text.trim().is_empty() {
            return fail(FERROUS_VST3_E_INVALID, "cache path is empty");
        }
        options.cache_path = Some(PathBuf::from(text));
    }
    let cancel = || match should_cancel {
        // SAFETY: caller contract; callback must not unwind.
        Some(f) => (unsafe { f(cancel_user) }) != 0,
        None => false,
    };
    let mut progress = |p: &ferrous_vst3::ScanProgress| {
        if let Some(f) = on_progress {
            // SAFETY: caller contract; callback must not unwind.
            unsafe {
                f(
                    progress_user,
                    p.scanned.min(u32::MAX as usize) as u32,
                    p.total.min(u32::MAX as usize) as u32,
                )
            }
        }
    };
    let report = ferrous_vst3::scan_dirs(&dirs, &options, &cancel, &mut progress);
    // SAFETY: forwarded contract.
    unsafe { write_json(out, &ScanResult::from(report)) }
}

/// The folders searched by default, as a JSON array of strings.
///
/// # Safety
/// `out` must be writable storage for one `char*`; free the result with
/// [`ferrous_vst3_string_free`].
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_default_search_paths_json(
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        let paths = ferrous_vst3::default_search_paths();
        // SAFETY: forwarded contract.
        unsafe { write_json(out, &paths) }
    })
}

/// Lists the effect plugins in `search_paths_json` (a JSON array of folder paths) or, when
/// that is null, in the default VST3 folders.
///
/// The scan is incremental and cached: an unchanged bundle's classes come from the scan cache
/// (the settings folder, or `FERROUS_VST3_CACHE`) and its binary is **not** loaded, so a rescan
/// after installing one plugin only loads that plugin. The result is
/// `{"plugins":[{"path","cid","name","vendor","category","has_editor"}],"errors":[{"path",
/// "message"}],"cached":n,"loaded":n,"total":n,"cancelled":false,"elapsed_ms":n}`, where `cached`
/// and `loaded` count *bundles*. A bundle that fails to load is reported in `errors`, is not
/// cached, and does not fail the call.
///
/// Use [`ferrous_vst3_scan_ex_json`] to force a rescan, choose the cache file, watch progress or
/// cancel. Scanning still loads the changed plugin binaries into this process: call it from a
/// worker thread, ideally in a helper process.
///
/// # Safety
/// `search_paths_json` must be null or NUL-terminated UTF-8. `out` must be writable storage
/// for one `char*`; free the result with [`ferrous_vst3_string_free`].
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_scan_json(
    search_paths_json: *const c_char,
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        // SAFETY: forwarded contract (no cache path, progress or cancel callback).
        unsafe {
            scan_impl(
                search_paths_json,
                std::ptr::null(),
                true,
                None,
                std::ptr::null_mut(),
                None,
                std::ptr::null_mut(),
                out,
            )
        }
    })
}

/// [`ferrous_vst3_scan_json`] with cache control, progress and cancellation.
///
/// `cache_path` is the cache file to read and write; null uses the default (the settings folder,
/// or `FERROUS_VST3_CACHE`). Pass the same file from every process that scans the same folders.
/// `use_cache` is 1 for an incremental scan, 0 to load every bundle (a forced rescan; the cache is
/// rewritten from what loads).
///
/// `on_progress` (optional) is called on the calling thread before the first bundle and after
/// each one. `should_cancel` (optional) is polled before each bundle; when it returns non-zero the
/// scan stops with `cancelled` set and the plugin list so far, and the cache it built is kept, so
/// calling again resumes the scan. A load is never interrupted.
///
/// The result is the same JSON as [`ferrous_vst3_scan_json`]; `cancelled == true` means `plugins`
/// is partial.
///
/// # Safety
/// The strings must be null or NUL-terminated UTF-8. The callbacks must not unwind, must not call
/// back into this library, and `progress_user`/`cancel_user` must stay valid for the call.
/// `out` must be writable storage for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_scan_ex_json(
    search_paths_json: *const c_char,
    cache_path: *const c_char,
    use_cache: i32,
    on_progress: FerrousVst3ScanProgressFn,
    progress_user: *mut c_void,
    should_cancel: FerrousVst3ScanCancelFn,
    cancel_user: *mut c_void,
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        // SAFETY: forwarded contract.
        unsafe {
            scan_impl(
                search_paths_json,
                cache_path,
                use_cache != 0,
                on_progress,
                progress_user,
                should_cancel,
                cancel_user,
                out,
            )
        }
    })
}

// ------------------------------------------------------------------ instances

/// Creates and starts plugin class `cid` (32 hex digits) from `bundle_path`, for stereo blocks
/// of up to `max_block` frames at `sample_rate`. `state` is a string from
/// [`ferrous_vst3_plugin_save_state`] to restore, or null.
///
/// # Safety
/// The strings must be null (where allowed) or NUL-terminated UTF-8. `out` must be writable
/// storage for one pointer; on success release it with [`ferrous_vst3_plugin_destroy`].
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_load(
    bundle_path: *const c_char,
    cid: *const c_char,
    sample_rate: f64,
    max_block: u32,
    state: *const c_char,
    out: *mut *mut FerrousVst3Plugin,
) -> FerrousVst3Code {
    guard(|| {
        if out.is_null() {
            return fail(FERROUS_VST3_E_INVALID, "null output pointer");
        }
        // SAFETY: out is non-null and writable.
        unsafe { *out = std::ptr::null_mut() };
        if !(sample_rate.is_finite() && sample_rate > 0.0) || max_block == 0 {
            return fail(
                FERROUS_VST3_E_INVALID,
                "sample_rate and max_block must be positive",
            );
        }
        // SAFETY: caller contract for all three strings.
        let (bundle, cid, state) = unsafe {
            let bundle = match input_str(bundle_path) {
                Ok(s) => s,
                Err(c) => return c,
            };
            let cid = match input_str(cid) {
                Ok(s) => s,
                Err(c) => return c,
            };
            let state = if state.is_null() {
                None
            } else {
                match input_str(state) {
                    Ok(s) => Some(s),
                    Err(c) => return c,
                }
            };
            (bundle, cid, state)
        };
        match Plugin::load(
            Path::new(bundle),
            cid,
            sample_rate,
            max_block as usize,
            state,
        ) {
            Ok(plugin) => {
                // A cached plugin was published without loading, so its editor hint is learned
                // here, once, and a later scan can show it without loading either.
                if cfg!(windows) {
                    ferrous_vst3::cache::record_editor(Path::new(bundle), cid, plugin.has_editor());
                }
                let handle = Box::new(FerrousVst3Plugin {
                    editor: Mutex::new(None),
                    plugin: Mutex::new(plugin),
                });
                // SAFETY: out is non-null and writable.
                unsafe { *out = Box::into_raw(handle) };
                FERROUS_VST3_OK
            }
            Err(e) => fail(FERROUS_VST3_E_LOAD, format!("{e:#}")),
        }
    })
}

/// Destroys a plugin, closing its editor first. Null is accepted.
///
/// # Safety
/// `plugin` must be null or a handle from [`ferrous_vst3_plugin_load`] not destroyed yet, and
/// no other call may be running on it.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_destroy(plugin: *mut FerrousVst3Plugin) {
    if plugin.is_null() {
        return;
    }
    let _ = guard(|| {
        // SAFETY: per the contract the handle is live and unique; dropping closes the editor
        // before the plugin (field order) and then unloads the plugin.
        drop(unsafe { Box::from_raw(plugin) });
        FERROUS_VST3_OK
    });
}

fn with_plugin<F>(plugin: *mut FerrousVst3Plugin, f: F) -> FerrousVst3Code
where
    F: FnOnce(&FerrousVst3Plugin) -> FerrousVst3Code,
{
    // SAFETY: a non-null handle is live per the ABI contract.
    match unsafe { plugin.as_ref() } {
        Some(p) => f(p),
        None => fail(FERROUS_VST3_E_INVALID, "null plugin handle"),
    }
}

/// The plugin's display name. Free with [`ferrous_vst3_string_free`].
///
/// # Safety
/// `plugin` must be a live handle; `out` writable storage for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_name(
    plugin: *mut FerrousVst3Plugin,
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            let name = p.plugin.lock().name.clone();
            // SAFETY: forwarded contract.
            unsafe { write_string(out, &name) }
        })
    })
}

/// Component and controller state as one string, for [`ferrous_vst3_plugin_load`] later.
///
/// # Safety
/// `plugin` must be a live handle; `out` writable storage for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_save_state(
    plugin: *mut FerrousVst3Plugin,
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            let state = p.plugin.lock().save_state();
            // SAFETY: forwarded contract.
            unsafe { write_string(out, &state) }
        })
    })
}

// ------------------------------------------------------------------ parameters

#[derive(Serialize)]
struct ParamJson {
    id: u32,
    name: String,
    units: String,
    /// 0 = continuous, 1 = toggle, n = n+1 discrete steps.
    steps: i32,
    default: f64,
    value: f64,
    display: String,
    read_only: bool,
    is_bypass: bool,
}

/// The visible parameters as a JSON array of `{id,name,units,steps,default,value,display,
/// read_only,is_bypass}`; `value`/`default` are normalised 0..1.
///
/// # Safety
/// `plugin` must be a live handle; `out` writable storage for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_params_json(
    plugin: *mut FerrousVst3Plugin,
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            let params: Vec<ParamJson> = p
                .plugin
                .lock()
                .params()
                .into_iter()
                .map(|x| ParamJson {
                    id: x.id,
                    name: x.title,
                    units: x.units,
                    steps: x.steps,
                    default: x.default,
                    value: x.value,
                    display: x.display,
                    read_only: x.read_only,
                    is_bypass: x.is_bypass,
                })
                .collect();
            // SAFETY: forwarded contract.
            unsafe { write_json(out, &params) }
        })
    })
}

/// Sets parameter `id` to the normalised `value` (clamped to 0..1). The processor and the
/// open editor both see it.
///
/// # Safety
/// `plugin` must be a live handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_set_param(
    plugin: *mut FerrousVst3Plugin,
    id: u32,
    value: f64,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            if !value.is_finite() {
                return fail(FERROUS_VST3_E_INVALID, "parameter value must be finite");
            }
            let guard = p.plugin.lock();
            if !guard.params().iter().any(|x| x.id == id) {
                return fail(FERROUS_VST3_E_NOT_FOUND, format!("no parameter {id}"));
            }
            guard.set_param(id, value);
            FERROUS_VST3_OK
        })
    })
}

/// Reads parameter `id`: its normalised value to `*value` and its display text to `*display`
/// (free with [`ferrous_vst3_string_free`]; may be null to skip).
///
/// # Safety
/// `plugin` must be a live handle; `value` writable; `display` null or writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_get_param(
    plugin: *mut FerrousVst3Plugin,
    id: u32,
    value: *mut f64,
    display: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            if value.is_null() {
                return fail(FERROUS_VST3_E_INVALID, "null value pointer");
            }
            let found = p.plugin.lock().params().into_iter().find(|x| x.id == id);
            let Some(param) = found else {
                return fail(FERROUS_VST3_E_NOT_FOUND, format!("no parameter {id}"));
            };
            // SAFETY: value is non-null and writable.
            unsafe { *value = param.value };
            if display.is_null() {
                FERROUS_VST3_OK
            } else {
                // SAFETY: forwarded contract.
                unsafe { write_string(display, &param.display) }
            }
        })
    })
}

// ------------------------------------------------------------------ programs

/// The program (factory preset) list as JSON: `{"param_id":u32|null,"current":i32,
/// "list_name":"","programs":["..."]}`. `param_id` is null when the plugin has no programs.
///
/// # Safety
/// `plugin` must be a live handle; `out` writable storage for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_programs_json(
    plugin: *mut FerrousVst3Plugin,
    out: *mut *mut c_char,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            let info = match p.plugin.lock().edit_controller() {
                Some(c) => programs::read(&c),
                None => programs::read_none(),
            };
            // SAFETY: forwarded contract.
            unsafe { write_json(out, &info) }
        })
    })
}

/// Selects program `index` (0-based, as listed by [`ferrous_vst3_plugin_programs_json`]).
///
/// # Safety
/// `plugin` must be a live handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_set_program(
    plugin: *mut FerrousVst3Plugin,
    index: i32,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            let guard = p.plugin.lock();
            let Some(controller) = guard.edit_controller() else {
                return fail(FERROUS_VST3_E_NOT_FOUND, "the plugin has no programs");
            };
            match programs::select(&controller, index) {
                Some((id, value, _)) => {
                    guard.set_param(id, value);
                    FERROUS_VST3_OK
                }
                None => fail(FERROUS_VST3_E_NOT_FOUND, format!("no program {index}")),
            }
        })
    })
}

// ------------------------------------------------------------------ editor

/// Whether the plugin has an editor this platform can host.
///
/// # Safety
/// `plugin` must be a live handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_plugin_has_editor(plugin: *mut FerrousVst3Plugin) -> i32 {
    guard_value(0, || {
        // SAFETY: a non-null handle is live per the contract.
        match unsafe { plugin.as_ref() } {
            Some(p) if cfg!(windows) => i32::from(p.plugin.lock().has_editor()),
            _ => 0,
        }
    })
}

#[cfg(windows)]
fn auto_scale(parent: *mut c_void) -> f32 {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    // SAFETY: GetDpiForWindow tolerates an invalid handle (returns 0).
    let dpi = unsafe { GetDpiForWindow(HWND(parent)) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

#[cfg(not(windows))]
#[allow(dead_code)]
fn auto_scale(_parent: *mut c_void) -> f32 {
    1.0
}

/// Opens the plugin's editor inside the window `parent_hwnd` (an `HWND`, as `void*`).
///
/// `dpi_scale` is the content scale factor (1.0 = 96 dpi, 1.5 = 144 dpi); pass `0` to read it
/// from the window. `on_resize`, if non-null, is called with `user` when the plugin asks for
/// a new size; resize the parent to it. `*out_size` receives the initial size in device
/// pixels. Must run on the thread that owns `parent_hwnd`. Windows only.
///
/// # Safety
/// `plugin` must be a live handle. `parent_hwnd` must stay a valid window of the calling
/// thread until [`ferrous_vst3_editor_close`]. `on_resize`/`user` must stay valid until then.
/// `out_size` must be null or writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_editor_open(
    plugin: *mut FerrousVst3Plugin,
    parent_hwnd: *mut c_void,
    dpi_scale: f64,
    on_resize: FerrousVst3ResizeFn,
    user: *mut c_void,
    out_size: *mut FerrousVst3Size,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| {
            #[cfg(not(windows))]
            {
                let _ = (p, parent_hwnd, dpi_scale, on_resize, user, out_size);
                fail(
                    FERROUS_VST3_E_UNSUPPORTED,
                    "plugin editors can only be hosted on Windows",
                )
            }
            #[cfg(windows)]
            {
                if parent_hwnd.is_null() {
                    return fail(FERROUS_VST3_E_INVALID, "null parent window");
                }
                if dpi_scale.is_nan() || dpi_scale < 0.0 {
                    return fail(FERROUS_VST3_E_INVALID, "dpi_scale must be 0 or positive");
                }
                let mut slot = p.editor.lock();
                if slot.is_some() {
                    return fail(FERROUS_VST3_E_STATE, "the editor is already open");
                }
                let Some(controller) = p.plugin.lock().edit_controller() else {
                    return fail(FERROUS_VST3_E_EDITOR, "the plugin has no editor");
                };
                let view = match editor::create_view(&controller) {
                    Ok(v) => v,
                    Err(e) => return fail(FERROUS_VST3_E_EDITOR, e),
                };
                drop(controller);
                let scale = if dpi_scale > 0.0 {
                    dpi_scale as f32
                } else {
                    auto_scale(parent_hwnd)
                };
                // SAFETY: forwarded contract.
                let ed = match unsafe {
                    Editor::attach(
                        view,
                        parent_hwnd,
                        vst3::Steinberg::kPlatformTypeHWND,
                        scale,
                        on_resize,
                        user,
                    )
                } {
                    Ok(e) => e,
                    Err(e) => return fail(FERROUS_VST3_E_EDITOR, e),
                };
                let (w, h) = ed.state().size();
                if !out_size.is_null() {
                    // SAFETY: non-null and writable per the contract.
                    unsafe {
                        *out_size = FerrousVst3Size {
                            width: w,
                            height: h,
                        }
                    };
                }
                *slot = Some(ed);
                FERROUS_VST3_OK
            }
        })
    })
}

fn with_editor<F>(plugin: *mut FerrousVst3Plugin, f: F) -> FerrousVst3Code
where
    F: FnOnce(&Editor) -> FerrousVst3Code,
{
    with_plugin(plugin, |p| match p.editor.lock().as_ref() {
        Some(ed) => f(ed),
        None => fail(FERROUS_VST3_E_STATE, "the editor is not open"),
    })
}

/// Closes the editor (the view is detached; the parent window stays the caller's). Closing a
/// plugin with no open editor returns `FERROUS_VST3_E_STATE`.
///
/// # Safety
/// `plugin` must be a live handle; call on the GUI thread, not from the resize callback.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_editor_close(
    plugin: *mut FerrousVst3Plugin,
) -> FerrousVst3Code {
    guard(|| {
        with_plugin(plugin, |p| match p.editor.lock().take() {
            Some(ed) => {
                drop(ed);
                FERROUS_VST3_OK
            }
            None => fail(FERROUS_VST3_E_STATE, "the editor is not open"),
        })
    })
}

/// 1 if the editor is open, else 0.
///
/// # Safety
/// `plugin` must be a live handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_editor_is_open(plugin: *mut FerrousVst3Plugin) -> i32 {
    guard_value(0, || {
        // SAFETY: a non-null handle is live per the contract.
        match unsafe { plugin.as_ref() } {
            Some(p) => i32::from(p.editor.lock().is_some()),
            None => 0,
        }
    })
}

/// The editor's current size in device pixels.
///
/// # Safety
/// `plugin` must be a live handle; `out` writable.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_editor_get_size(
    plugin: *mut FerrousVst3Plugin,
    out: *mut FerrousVst3Size,
) -> FerrousVst3Code {
    guard(|| {
        with_editor(plugin, |ed| {
            if out.is_null() {
                return fail(FERROUS_VST3_E_INVALID, "null size pointer");
            }
            let (width, height) = ed.state().size();
            // SAFETY: non-null and writable per the contract.
            unsafe { *out = FerrousVst3Size { width, height } };
            FERROUS_VST3_OK
        })
    })
}

/// 1 if the user may resize the editor, 0 if its size is fixed (or it is not open).
///
/// # Safety
/// `plugin` must be a live handle.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_editor_can_resize(plugin: *mut FerrousVst3Plugin) -> i32 {
    guard_value(0, || {
        // SAFETY: a non-null handle is live per the contract.
        match unsafe { plugin.as_ref() } {
            Some(p) => p
                .editor
                .lock()
                .as_ref()
                .map_or(0, |e| i32::from(e.can_resize())),
            None => 0,
        }
    })
}

/// Tells the editor its window is now `width` x `height` device pixels. The plugin may
/// constrain it (and a fixed-size editor ignores it); `*applied` receives the size it settled
/// on, which the caller should resize its window to.
///
/// # Safety
/// `plugin` must be a live handle; `applied` null or writable. GUI thread only.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_editor_set_size(
    plugin: *mut FerrousVst3Plugin,
    width: i32,
    height: i32,
    applied: *mut FerrousVst3Size,
) -> FerrousVst3Code {
    guard(|| {
        with_editor(plugin, |ed| {
            if width <= 0 || height <= 0 {
                return fail(FERROUS_VST3_E_INVALID, "size must be positive");
            }
            let (w, h) = ed.set_size(width, height);
            if !applied.is_null() {
                // SAFETY: non-null and writable per the contract.
                unsafe {
                    *applied = FerrousVst3Size {
                        width: w,
                        height: h,
                    }
                };
            }
            FERROUS_VST3_OK
        })
    })
}

/// Changes the content scale factor (1.0 = 96 dpi) after a monitor or DPI change. Returns
/// `FERROUS_VST3_E_UNSUPPORTED` if the plugin can't rescale; re-read the size afterwards with
/// [`ferrous_vst3_editor_get_size`], since plugins usually resize themselves.
///
/// # Safety
/// `plugin` must be a live handle. GUI thread only.
#[no_mangle]
pub unsafe extern "C" fn ferrous_vst3_editor_set_dpi_scale(
    plugin: *mut FerrousVst3Plugin,
    scale: f64,
) -> FerrousVst3Code {
    guard(|| {
        with_editor(plugin, |ed| {
            if !(scale.is_finite() && scale > 0.0) {
                return fail(FERROUS_VST3_E_INVALID, "scale must be positive");
            }
            if ed.set_scale(scale as f32) {
                FERROUS_VST3_OK
            } else {
                fail(
                    FERROUS_VST3_E_UNSUPPORTED,
                    "the plugin editor can't rescale",
                )
            }
        })
    })
}
