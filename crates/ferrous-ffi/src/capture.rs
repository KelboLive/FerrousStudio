//! Capture-probe and source-catalog JSON.
//!
//! These four calls answer "what can this machine capture, and what can the engine create?"
//! without duplicating the model in the shell:
//!
//! | Call | Answers |
//! |---|---|
//! | [`ferrous_capture_monitors_json`] | every display, its geometry/DPI and a ready `SourceConfig` |
//! | [`ferrous_capture_windows_json`] | capturable top-level windows (bounded), with a ready `SourceConfig` |
//! | [`ferrous_capture_cameras_json`] | video capture devices, addressed by the id the media path expects |
//! | [`ferrous_source_kinds_json`] | every `SourceConfig` variant plus the fields an editor may show |
//!
//! The first two read the same Win32 enumeration the engine's capture path uses; the catalog is
//! generated from `ferrous_core::SourceConfig`, so a variant cannot silently drop out of the
//! editor (the macro below is an exhaustive match: adding a variant fails the build here too).
//!
//! ## Threading
//! The handle is validated but no engine state is read: enumeration is the OS's and works before
//! `FERROUS_EV_ENGINE_STARTED`. Enumerating monitors/windows/cameras touches Win32 (and starts
//! Media Foundation for cameras), so call them from a worker, not the GUI thread. The catalog is
//! cheap and pure.
//!
//! ## Ownership
//! Every `char**` result is Rust-allocated UTF-8 and must be freed with
//! [`crate::ferrous_string_free`]. A null `out` is `FERROUS_E_INVALID` and writes nothing.

use std::ffi::c_char;

use ferrous_capture::{CameraInfo, MonitorInfo, WindowInfo, MAX_CAPTURE_WINDOWS};
use ferrous_core::SourceConfig;
use serde::Serialize;
use serde_json::{json, Value};

use crate::engine::{as_ref, FerrousEngine};
use crate::error::{begin, guard, set_last_error, FerrousCode, FERROUS_E_ENGINE};
use crate::strings::write_string;

/// Most cameras one call reports. A machine with more is truncated and says so.
pub const MAX_CAPTURE_CAMERAS: usize = 64;

// ---------------------------------------------------------------------------------------------
// Shared JSON plumbing

fn write_json<T: Serialize>(out: *mut *mut c_char, value: &T) -> FerrousCode {
    match serde_json::to_string(value) {
        // SAFETY: `out` is writable per the entry point's contract.
        Ok(text) => unsafe { write_string(out, &text) },
        Err(error) => {
            set_last_error(format!("could not serialise the capture list: {error}"));
            FERROUS_E_ENGINE
        }
    }
}

/// Validates the handle. Enumeration itself needs no engine, so this deliberately does not wait
/// for a running slot (a shell may open Add Source while the engine is still starting).
fn check_handle(handle: *mut FerrousEngine) -> Result<(), FerrousCode> {
    // SAFETY: the caller passes the handle it received.
    match unsafe { as_ref(handle) } {
        Ok(_) => Ok(()),
        Err(code) => Err(code),
    }
}

fn config_value(config: &SourceConfig) -> Value {
    serde_json::to_value(config).unwrap_or(Value::Null)
}

// ---------------------------------------------------------------------------------------------
// Monitors

#[derive(Serialize)]
struct MonitorsJson {
    monitors: Vec<MonitorJson>,
    count: usize,
}

#[derive(Serialize)]
struct MonitorJson {
    /// The value to store in `SourceConfig::DisplayCapture::monitor_index`.
    index: usize,
    /// Stable key: the Windows device name (`\\.\DISPLAY1`).
    id: String,
    device_name: String,
    /// User-facing monitor name; the device name when Windows reports none.
    friendly_name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    /// Effective DPI (96 = 100 %).
    dpi: u32,
    /// `dpi / 96`; 1.0 at 100 %.
    scale: f32,
    primary: bool,
    /// Current refresh rate, or 0 when Windows does not report one.
    refresh_hz: u32,
    /// `DISPLAYCONFIG_TARGET_DEVICE_NAME.monitorDevicePath`: the strongest identity tier, when
    /// Windows reports one. Also inside `source.display_id`.
    monitor_path: Option<String>,
    /// The output adapter's LUID as a decimal string. A string because an i64 LUID does not survive
    /// a JSON number in JavaScript; `null` when the topology does not report the output.
    adapter_luid: Option<String>,
    /// `DISPLAYCONFIG_PATH_TARGET_INFO.id` ("which port"), when reported.
    target_id: Option<u32>,
    /// Ready to pass to `ferrous_source_add_json`: `{"kind":"display_capture",...,"display_id":…}`.
    source: Value,
}

impl MonitorJson {
    /// Builds one row, reusing the caller's display-topology snapshot (one `QueryDisplayConfig` per
    /// list instead of one per monitor). The snapshot is matched by GDI device name, exactly as
    /// [`MonitorInfo::display_id`] does.
    fn from_monitor(monitor: &MonitorInfo, targets: &[ferrous_capture::DisplayTarget]) -> Self {
        let target = targets
            .iter()
            .find(|t| t.device_name.eq_ignore_ascii_case(&monitor.device_name));
        let display_id = match target {
            Some(target) => ferrous_core::DisplayId {
                path: target.path.clone(),
                adapter_luid: target.adapter_luid,
                target_id: target.target_id,
                device_name: Some(monitor.device_name.clone()),
            },
            None => ferrous_core::DisplayId {
                device_name: Some(monitor.device_name.clone()),
                ..Default::default()
            },
        };
        let source = ferrous_core::SourceConfig::DisplayCapture {
            monitor_index: monitor.index,
            display_id: Some(display_id.clone()),
            capture_cursor: true,
            max_fps: 0,
        };
        Self {
            index: monitor.index,
            id: monitor.id.clone(),
            device_name: monitor.device_name.clone(),
            friendly_name: monitor.name.clone(),
            x: monitor.x,
            y: monitor.y,
            width: monitor.width,
            height: monitor.height,
            dpi: monitor.dpi,
            scale: monitor.dpi as f32 / 96.0,
            primary: monitor.primary,
            refresh_hz: monitor.refresh_hz,
            monitor_path: display_id.path.clone(),
            // A string, not a number: an i64 LUID loses precision in JSON/JavaScript.
            adapter_luid: display_id.adapter_luid.map(|luid| luid.to_string()),
            target_id: display_id.target_id,
            source: config_value(&source),
        }
    }
}

impl From<&MonitorInfo> for MonitorJson {
    fn from(monitor: &MonitorInfo) -> Self {
        Self::from_monitor(monitor, &ferrous_capture::display_targets())
    }
}

/// Every display, as `{"monitors":[...],"count":N}`.
///
/// `index` is what a display-capture `SourceConfig` stores, and it is positional; `id`/`device_name`
/// (`\\.\DISPLAY1`) and the stronger `monitor_path`/`adapter_luid`/`target_id` tiers are the stable
/// identity. Coordinates are physical pixels, so a negative `x` is a monitor left of the primary
/// one. `source` is a complete `SourceConfig` (`kind: "display_capture"`) carrying the same
/// `display_id`, ready to pass straight to `ferrous_source_add_json`.
///
/// One `QueryDisplayConfig` feeds the whole list (via [`ferrous_capture::display_targets`]).
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_capture_monitors_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if let Err(code) = check_handle(handle) {
            return code;
        }
        let targets = ferrous_capture::display_targets();
        let monitors: Vec<MonitorJson> = ferrous_capture::list_monitors()
            .iter()
            .map(|monitor| MonitorJson::from_monitor(monitor, &targets))
            .collect();
        let json = MonitorsJson {
            count: monitors.len(),
            monitors,
        };
        write_json(out, &json)
    })
}

// ---------------------------------------------------------------------------------------------
// Windows

#[derive(Serialize)]
struct WindowsJson {
    windows: Vec<WindowJson>,
    count: usize,
    /// The bound this call applies to the returned list.
    limit: usize,
    /// True when more capturable windows existed than were returned.
    truncated: bool,
}

#[derive(Serialize)]
struct WindowJson {
    /// The `HWND` as a hexadecimal string (`0x...`), for display and logging.
    hwnd: String,
    title: String,
    class: String,
    process_id: u32,
    /// Image name (`Code.exe`); empty when Windows refuses it for an elevated/anti-cheat process.
    process_name: String,
    /// False only for a window the enumeration could not address; the list skips those.
    capturable: bool,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    /// Ready for `ferrous_source_add_json` (`kind: "window_capture"`, matched by title).
    source: Value,
}

impl From<&WindowInfo> for WindowJson {
    fn from(window: &WindowInfo) -> Self {
        Self {
            hwnd: format!("0x{:X}", window.hwnd),
            title: window.title.clone(),
            class: window.class.clone(),
            process_id: window.process_id,
            process_name: window.process.clone(),
            capturable: window.capturable,
            x: window.x,
            y: window.y,
            width: window.width,
            height: window.height,
            source: config_value(&window.window_source()),
        }
    }
}

/// Capturable top-level windows, as
/// `{"windows":[...],"count":N,"limit":400,"truncated":false}`.
///
/// Only windows Windows Graphics Capture can take are listed: visible, titled, not a tool or
/// child window, not DWM-cloaked (another virtual desktop/session), not minimized and not
/// zero-area. At most [`ferrous_capture::MAX_CAPTURE_WINDOWS`] (400) entries are returned, in
/// z-order; `truncated` says whether more existed. `source.title_contains` is the window title,
/// which is how `SourceConfig::WindowCapture` finds it again.
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_capture_windows_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if let Err(code) = check_handle(handle) {
            return code;
        }
        let (windows, truncated) = ferrous_capture::list_capture_windows(MAX_CAPTURE_WINDOWS);
        let windows: Vec<WindowJson> = windows.iter().map(WindowJson::from).collect();
        let json = WindowsJson {
            count: windows.len(),
            windows,
            limit: MAX_CAPTURE_WINDOWS,
            truncated,
        };
        write_json(out, &json)
    })
}

// ---------------------------------------------------------------------------------------------
// Cameras

#[derive(Serialize)]
struct CamerasJson {
    cameras: Vec<CameraJson>,
    count: usize,
    limit: usize,
    truncated: bool,
}

#[derive(Serialize)]
struct CameraJson {
    /// A unique key for this row: the Media Foundation device path when present, otherwise
    /// `index:N`. Two identical cameras keep distinct keys.
    key: String,
    /// Position in this list; also the fallback key.
    index: usize,
    /// The legacy friendly name `SourceConfig::VideoDevice::device` holds. **Not unique**: two
    /// identical webcams share it, so it is never used as a list key.
    id: String,
    name: String,
    /// Media Foundation symbolic link of the device instance: the stable address a pick stores
    /// (`source.device_path`).
    device_path: Option<String>,
    /// True when another entry in this list has the same friendly name; the picker shows the path
    /// suffix so the two rows can be told apart.
    duplicate_name: bool,
    /// Ready for `ferrous_source_add_json` (`kind: "video_device"`, carrying `device_path`).
    /// Send it verbatim: it is the whole address.
    source: Value,
}

impl From<&CameraInfo> for CameraJson {
    /// List-relative fields are left for [`finish_cameras`], which needs the whole list.
    fn from(camera: &CameraInfo) -> Self {
        Self {
            key: String::new(),
            index: 0,
            id: camera.id.clone(),
            name: camera.name.clone(),
            device_path: camera.device_path.clone(),
            duplicate_name: false,
            source: config_value(&camera.camera_source()),
        }
    }
}

/// Fills the list-relative fields (`index`, `key`, `duplicate_name`) once the whole list is known.
fn finish_cameras(cameras: &mut [CameraJson]) {
    let names: Vec<String> = cameras.iter().map(|c| c.name.to_lowercase()).collect();
    for (index, camera) in cameras.iter_mut().enumerate() {
        camera.index = index;
        camera.duplicate_name = names.iter().filter(|name| **name == names[index]).count() > 1;
        camera.key = match camera
            .device_path
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            Some(path) => path.to_string(),
            None => format!("index:{index}"),
        };
    }
}

/// Video capture devices, as
/// `{"cameras":[...],"count":N,"limit":64,"truncated":false}`. May legitimately be empty (a
/// machine without a webcam); callers should treat `count: 0` as "none", not as an error.
///
/// `key` identifies the row and is unique even when two identical cameras share a friendly name:
/// it is the Media Foundation device path when present, otherwise `index:N`. `index` is the row's
/// position and `duplicate_name` says the list has another camera with the same friendly name (the
/// picker shows the path suffix). `id` is the legacy friendly name the engine's Media Foundation/
/// FFmpeg path matches case-insensitively; `source` is a complete `SourceConfig`
/// (`kind: "video_device"`) carrying both `device` and the stable `device_path`, so a pick stores
/// the identity as well as the mirror.
///
/// Enumerating devices starts Media Foundation, so call it from a worker thread.
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_capture_cameras_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if let Err(code) = check_handle(handle) {
            return code;
        }
        let all = ferrous_capture::list_cameras();
        let truncated = all.len() > MAX_CAPTURE_CAMERAS;
        let mut cameras: Vec<CameraJson> = all
            .iter()
            .take(MAX_CAPTURE_CAMERAS)
            .map(CameraJson::from)
            .collect();
        finish_cameras(&mut cameras);
        let json = CamerasJson {
            count: cameras.len(),
            cameras,
            limit: MAX_CAPTURE_CAMERAS,
            truncated,
        };
        write_json(out, &json)
    })
}

// ---------------------------------------------------------------------------------------------
// Source catalog

#[derive(Serialize)]
struct SourceKindsJson {
    kinds: Vec<KindJson>,
    count: usize,
}

#[derive(Serialize)]
struct KindJson {
    /// The serde discriminator (`display_capture`, `video_device`, …), as stored in JSON.
    kind: String,
    label: &'static str,
    /// The Add Source section key (`video`, `audio`, `image_text_media`, `scene`, `network`,
    /// `plugins`). Sections appear in the order their first kind appears in `kinds`.
    group: &'static str,
    /// The section's title, so the shell holds no title table.
    group_label: &'static str,
    /// `color`/`test_pattern`: cannot fail, need no permission and always have a size.
    synthetic: bool,
    /// `immediate`: add `default` as it is. `pick-first`: never create from `default`; open the
    /// picker/editor and create only after the `needs_pick` fields are non-empty.
    creatable: &'static str,
    /// Field names that must be non-empty before a `pick-first` kind may be created.
    needs_pick: Vec<&'static str>,
    /// One sentence for the menu row and the empty state.
    help: &'static str,
    /// A complete, valid `SourceConfig` with the variant's defaults. `ferrous_source_add_json`
    /// accepts it as `source` as-is.
    #[serde(rename = "default")]
    default_config: Value,
    /// True for `scene`/`clone`: the engine composes these instead of `ferrous-capture`.
    engine_owned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'static str>,
    fields: Vec<FieldJson>,
}

/// The shell-facing metadata of one kind: where it appears, how it is created, what it needs.
#[derive(Clone, Copy)]
struct KindUi {
    group: &'static str,
    group_label: &'static str,
    synthetic: bool,
    creatable: &'static str,
    needs_pick: &'static [&'static str],
    help: &'static str,
}

/// One editable field of a source kind. `type` tells the editor which widget to build; `source`
/// names the list that populates a choice (see the module docs / `QT-ENGINE-ABI.md`).
#[derive(Serialize)]
struct FieldJson {
    name: &'static str,
    label: &'static str,
    #[serde(rename = "type")]
    field_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<f64>,
    /// `px`, `fps`: appended to the editor's number row. Additive to the plan's field set.
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<Vec<&'static str>>,
    /// Where a choice gets its values: `monitors`, `windows`, `cameras`, `audio_inputs`,
    /// `audio_outputs`, `scenes`, `collection_items`, `windows.process_name`, `files`, `plugins`,
    /// `obs_plugins`. A `path` field names `files` and carries `accept`.
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'static str>,
    /// File extensions a path picker should offer (`["png","jpg",…]`).
    #[serde(skip_serializing_if = "Option::is_none")]
    accept: Option<Vec<&'static str>>,
    /// True when the path may also be a URL (`media` streams). Additive to the plan's field set.
    #[serde(default, skip_serializing_if = "is_false")]
    url: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    optional: bool,
    /// Mask the value in the editor (`link_receiver.pin`).
    #[serde(default, skip_serializing_if = "is_false")]
    secret: bool,
    /// True when the value names a device, file or target: changing it re-opens the capture, and a
    /// hand edit must clear the identity key.
    #[serde(default, skip_serializing_if = "is_false")]
    address: bool,
    /// The stable-id key that rides in the same `source` object (`display_id`, `window_id`,
    /// `device_path`). A hand edit of the field clears it, or the id would win at resolve time.
    #[serde(skip_serializing_if = "Option::is_none")]
    id_field: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'static str>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl FieldJson {
    fn new(name: &'static str, label: &'static str, field_type: &'static str) -> Self {
        Self {
            name,
            label,
            field_type,
            min: None,
            max: None,
            step: None,
            unit: None,
            default: None,
            options: None,
            source: None,
            accept: None,
            url: false,
            optional: false,
            secret: false,
            address: false,
            id_field: None,
            note: None,
        }
    }

    fn default_value(mut self, value: Value) -> Self {
        self.default = Some(value);
        self
    }

    fn range(mut self, min: f64, max: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
        self
    }

    fn step(mut self, step: f64) -> Self {
        self.step = Some(step);
        self
    }

    fn unit(mut self, unit: &'static str) -> Self {
        self.unit = Some(unit);
        self
    }

    fn options(mut self, options: &[&'static str]) -> Self {
        self.options = Some(options.to_vec());
        self
    }

    fn source(mut self, source: &'static str) -> Self {
        self.source = Some(source);
        self
    }

    fn accept(mut self, extensions: &[&'static str]) -> Self {
        self.accept = Some(extensions.to_vec());
        self
    }

    fn url(mut self) -> Self {
        self.url = true;
        self
    }

    fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// The field names a device: editing it re-opens the capture and invalidates the stored id.
    fn address(mut self) -> Self {
        self.address = true;
        self
    }

    /// The stable-id key this field mirrors (`display_id`, `window_id`, `device_path`). A hand
    /// edit removes it; a picker writes the whole `source` (id + mirror) instead.
    fn identity(mut self, key: &'static str) -> Self {
        self.address = true;
        self.id_field = Some(key);
        self
    }

    fn note(mut self, note: &'static str) -> Self {
        self.note = Some(note);
        self
    }
}

fn text(name: &'static str, label: &'static str) -> FieldJson {
    FieldJson::new(name, label, "string")
}

fn multiline(name: &'static str, label: &'static str) -> FieldJson {
    FieldJson::new(name, label, "text")
}

fn path(name: &'static str, label: &'static str) -> FieldJson {
    FieldJson::new(name, label, "path").source("files")
}

fn boolean(name: &'static str, label: &'static str, default: bool) -> FieldJson {
    FieldJson::new(name, label, "bool").default_value(json!(default))
}

fn int(name: &'static str, label: &'static str, min: f64, max: f64, default: i64) -> FieldJson {
    FieldJson::new(name, label, "int")
        .range(min, max)
        .step(1.0)
        .default_value(json!(default))
}

fn number(name: &'static str, label: &'static str, min: f64, max: f64, default: f64) -> FieldJson {
    FieldJson::new(name, label, "float")
        .range(min, max)
        .step(0.5)
        .default_value(json!(default))
}

fn color(name: &'static str, label: &'static str, default: [u8; 4]) -> FieldJson {
    FieldJson::new(name, label, "color").default_value(json!(default))
}

fn choice(
    name: &'static str,
    label: &'static str,
    source: &'static str,
    default: Value,
) -> FieldJson {
    FieldJson::new(name, label, "choice")
        .source(source)
        .default_value(default)
}

fn choice_of(
    name: &'static str,
    label: &'static str,
    options: &[&'static str],
    default: Value,
) -> FieldJson {
    FieldJson::new(name, label, "choice")
        .options(options)
        .default_value(default)
}

fn size(name: &'static str, label: &'static str) -> FieldJson {
    FieldJson::new(name, label, "size").default_value(json!(null))
}

fn json_object(name: &'static str, label: &'static str) -> FieldJson {
    FieldJson::new(name, label, "json")
}

macro_rules! source_catalog {
    ($(
        $variant:ident { $($field:ident : $value:expr),* $(,)? }
        => ($fields:expr, $available:expr, $engine_owned:expr, $ui:expr $(, $note:literal)?)
    ),* $(,)?) => {
        /// One representative `SourceConfig` per variant. The match below is what keeps this
        /// honest: adding a `SourceConfig` variant fails to compile here until it has an entry.
        fn catalog_configs() -> Vec<SourceConfig> {
            vec![$(SourceConfig::$variant { $($field: $value),* }),*]
        }

        fn catalog_fields(config: &SourceConfig) -> Vec<FieldJson> {
            match config {
                $(SourceConfig::$variant { .. } => $fields,)*
            }
        }

        fn catalog_meta(config: &SourceConfig) -> (bool, bool, KindUi, Option<&'static str>) {
            match config {
                $(SourceConfig::$variant { .. } => (
                    $available,
                    $engine_owned,
                    $ui,
                    None $(.or(Some($note)))?,
                ),)*
            }
        }
    };
}

// The catalog, grouped in the order Add Source shows it. `group`/`group_label` are the section key
// and title, so the shell holds no kind table; `creatable` says whether the default can be added
// as-is, and `needs_pick` names the fields a pick-first kind must fill first.
source_catalog! {
    DisplayCapture { monitor_index: 0usize, display_id: None, capture_cursor: true, max_fps: 0u32 } => (
        vec![
            choice("monitor_index", "Monitor", "monitors", json!(0))
                .identity("display_id")
                .note("picked from the enumerated displays; the pick stores the monitor's stable id"),
            boolean("capture_cursor", "Capture cursor", true),
            int("max_fps", "Max FPS", 0.0, 240.0, 0)
                .unit("fps")
                .note("0 = automatic (a little above the canvas rate)"),
        ],
        cfg!(windows), false,
        KindUi { group: "video", group_label: "Video capture", synthetic: false,
                 creatable: "pick-first", needs_pick: &["monitor_index"],
                 help: "Everything on one monitor." }
    ),
    DxgiDisplayCapture { monitor_index: 0usize, display_id: None, capture_cursor: true, max_fps: 0u32 } => (
        vec![
            choice("monitor_index", "Monitor", "monitors", json!(0))
                .identity("display_id")
                .note("picked from the enumerated displays; the pick stores the monitor's stable id"),
            boolean("capture_cursor", "Capture cursor", true)
                .note("Desktop Duplication does not compose the cursor; parity only"),
            int("max_fps", "Max FPS", 0.0, 60.0, 0).unit("fps").note("0 = automatic (60 Hz ceiling)"),
        ],
        cfg!(windows), false,
        KindUi { group: "video", group_label: "Video capture", synthetic: false,
                 creatable: "pick-first", needs_pick: &["monitor_index"],
                 help: "Everything on one monitor via Desktop Duplication — prototype, lowest GPU cost." },
        "prototype alternative to display_capture (DXGI Desktop Duplication)"
    ),
    WindowCapture { title_contains: String::new(), window_id: None, capture_cursor: true, max_fps: 0u32 } => (
        vec![
            choice("title_contains", "Window", "windows", json!(""))
                .identity("window_id")
                .note("picked from the capturable windows; the pick stores the window's handle too"),
            boolean("capture_cursor", "Capture cursor", true),
            int("max_fps", "Max FPS", 0.0, 240.0, 0).unit("fps").note("0 = automatic"),
        ],
        cfg!(windows), false,
        KindUi { group: "video", group_label: "Video capture", synthetic: false,
                 creatable: "pick-first", needs_pick: &["title_contains"],
                 help: "One application window, even while it sits behind another." }
    ),
    GameCapture { program: String::new(), capture_cursor: true, capture_audio: false, max_fps: 0u32 } => (
        vec![
            choice("program", "Program", "windows.process_name", json!(""))
                .address()
                .note("empty = follow the foreground game"),
            boolean("capture_cursor", "Capture cursor", true),
            boolean("capture_audio", "Capture audio", false),
            int("max_fps", "Max FPS", 0.0, 240.0, 0).unit("fps").note("0 = automatic"),
        ],
        cfg!(windows), false,
        KindUi { group: "video", group_label: "Video capture", synthetic: false,
                 creatable: "immediate", needs_pick: &[],
                 help: "A game or full-screen app; follows it when it restarts." }
    ),
    VideoDevice {
        device: String::new(),
        device_path: None,
        resolution: None,
        fps: None,
        audio_device: None
    } => (
        vec![
            choice("device", "Device", "cameras", json!("")).identity("device_path"),
            size("resolution", "Resolution").optional(),
            int("fps", "Frame rate", 1.0, 240.0, 30).unit("fps").optional(),
            choice("audio_device", "Audio device", "audio_inputs", json!(null))
                .optional()
                .note("capture-card audio; leave empty for a webcam"),
        ],
        true, false,
        KindUi { group: "video", group_label: "Video capture", synthetic: false,
                 creatable: "pick-first", needs_pick: &["device"],
                 help: "A webcam or capture card." }
    ),
    ApplicationAudio { process: String::new() } => (
        vec![
            choice("process", "Application", "windows.process_name", json!(""))
                .address()
                .note("image name such as discord.exe; the app must be running"),
        ],
        cfg!(windows), false,
        KindUi { group: "audio", group_label: "Audio", synthetic: false,
                 creatable: "pick-first", needs_pick: &["process"],
                 help: "Audio from one application's windows." }
    ),
    Image { path: std::path::PathBuf::new() } => (
        vec![
            path("path", "Image file")
                .address()
                .accept(&["png", "jpg", "jpeg", "bmp", "gif", "webp", "ico"]),
        ],
        true, false,
        KindUi { group: "image_text_media", group_label: "Image, text, media", synthetic: false,
                 creatable: "pick-first", needs_pick: &["path"],
                 help: "A still picture from a file." }
    ),
    Media { input: String::from(""), looping: false, hw_decode: true } => (
        vec![
            path("input", "File or URL")
                .address()
                .accept(&["mp4", "mkv", "mov", "webm", "avi", "mp3", "wav", "m4a", "flac"])
                .url(),
            boolean("looping", "Loop", false),
            boolean("hw_decode", "Hardware decode", true),
        ],
        true, false,
        KindUi { group: "image_text_media", group_label: "Image, text, media", synthetic: false,
                 creatable: "pick-first", needs_pick: &["input"],
                 help: "A video or audio file, or a stream URL." }
    ),
    Text {
        text: String::from("Ferrous Studio"),
        from_file: None,
        font: String::new(),
        size: 48.0f32,
        bgra: [255u8, 255, 255, 255],
        outline: ([0u8, 0, 0, 255], 0u32),
        background: [0u8, 0, 0, 0],
        align: ferrous_core::TextAlign::Left,
        wrap_width: 0u32
    } => (
        vec![
            multiline("text", "Text"),
            path("from_file", "Text file")
                .optional()
                .accept(&["txt"])
                .note("re-read every second; replaces the text above"),
            text("font", "Font").note("file name in the fonts folder or a path; empty = default"),
            number("size", "Size", 1.0, 512.0, 48.0).unit("px"),
            color("bgra", "Color", [255, 255, 255, 255]),
            FieldJson::new("outline", "Outline", "outline")
                .default_value(json!({"bgra": [0, 0, 0, 255], "width": 0}))
                .note("colour and width; width 0 = no outline"),
            color("background", "Background", [0, 0, 0, 0]),
            choice_of("align", "Alignment", &["Left", "Center", "Right"], json!("Left")),
            int("wrap_width", "Wrap width", 0.0, 8192.0, 0).unit("px").note("0 = no wrapping"),
        ],
        true, false,
        KindUi { group: "image_text_media", group_label: "Image, text, media", synthetic: false,
                 creatable: "immediate", needs_pick: &[],
                 help: "Text drawn by the CPU: type, file, outline and alignment." }
    ),
    Color { bgra: [0u8, 0, 255, 255], width: 1920u32, height: 1080u32 } => (
        vec![
            color("bgra", "Color", [0, 0, 255, 255]),
            int("width", "Width", 1.0, 16384.0, 1920).unit("px"),
            int("height", "Height", 1.0, 16384.0, 1080).unit("px"),
        ],
        true, false,
        KindUi { group: "image_text_media", group_label: "Image, text, media", synthetic: true,
                 creatable: "immediate", needs_pick: &[],
                 help: "A solid colour; no capture permission needed." }
    ),
    TestPattern { width: 1920u32, height: 1080u32 } => (
        vec![
            int("width", "Width", 1.0, 16384.0, 1920).unit("px"),
            int("height", "Height", 1.0, 16384.0, 1080).unit("px"),
        ],
        true, false,
        KindUi { group: "image_text_media", group_label: "Image, text, media", synthetic: true,
                 creatable: "immediate", needs_pick: &[],
                 help: "A test picture to check an output or a recording without capturing anything." }
    ),
    Scene { name: String::new() } => (
        vec![choice("name", "Scene", "scenes", json!("")).address()],
        true, true,
        KindUi { group: "scene", group_label: "Scene elements", synthetic: false,
                 creatable: "pick-first", needs_pick: &["name"],
                 help: "Another scene, composited inside this one." },
        "composed by the engine; must name an existing scene and may not cycle"
    ),
    Clone { source: 0u64 } => (
        vec![
            FieldJson::new("source", "Source item id", "id")
                .source("collection_items")
                .address()
                .default_value(json!(0)),
        ],
        true, true,
        KindUi { group: "scene", group_label: "Scene elements", synthetic: false,
                 creatable: "pick-first", needs_pick: &["source"],
                 help: "Show another source's picture without capturing it again." },
        "composed by the engine; shows another item's picture without capturing it again"
    ),
    Group { } => (
        vec![],
        true, true,
        KindUi { group: "scene", group_label: "Scene elements", synthetic: false,
                 creatable: "immediate", needs_pick: &[],
                 help: "A container for other sources. Position and uniform scale only." },
        "a container; its members have this item as their parent. Position and uniform scale only, and its volume and mute apply to its members"
    ),    Plugin { plugin: String::new(), settings: String::from("{}") } => (
        vec![
            choice("plugin", "Plugin", "plugins", json!("")).address(),
            json_object("settings", "Settings"),
        ],
        true, false,
        KindUi { group: "plugins", group_label: "Plugins", synthetic: false,
                 creatable: "pick-first", needs_pick: &["plugin"],
                 help: "A native Ferrous source plugin." },
        "requires a plugin DLL and fails to start when it is missing"
    ),
    ObsPlugin { type_id: String::new(), name: String::new(), settings: String::from("{}") } => (
        vec![
            choice("type_id", "OBS source type", "obs_plugins", json!("")).address(),
            text("name", "Instance name"),
            json_object("settings", "Settings"),
        ],
        true, false,
        KindUi { group: "plugins", group_label: "Plugins", synthetic: false,
                 creatable: "pick-first", needs_pick: &["type_id"],
                 help: "An OBS source type through the bundled libobs host." },
        "runs on the bundled libobs helper; fails to start when the host is missing"
    ),
    Browser { url: String::from("https://"), width: 1920u32, height: 1080u32, fps: 30u32, css: String::new(), auto_size: true } => (
        vec![
            text("url", "URL").address().note("the page to render"),
            int("width", "Width", 1.0, 16384.0, 1920).unit("px"),
            int("height", "Height", 1.0, 16384.0, 1080).unit("px"),
            int("fps", "Frame rate", 0.0, 240.0, 30).unit("fps").note("0 = canvas rate"),
            multiline("css", "Custom CSS"),
        ],
        true, false,
        KindUi { group: "network", group_label: "Network", synthetic: false,
                 creatable: "pick-first", needs_pick: &["url"],
                 help: "A web page rendered by WebView2." }
    ),
    LinkReceiver { sender: String::new(), pin: String::new() } => (
        vec![
            text("sender", "Sender")
                .address()
                .note("discovered sender name or host:port"),
            text("pin", "PIN").secret().note("empty unless the sender requires one"),
        ],
        true, false,
        KindUi { group: "network", group_label: "Network", synthetic: false,
                 creatable: "pick-first", needs_pick: &["sender"],
                 help: "A picture from another Ferrous instance over the network." }
    ),
}
fn catalog() -> SourceKindsJson {
    let mut kinds = Vec::new();
    for config in catalog_configs() {
        let (available, engine_owned, ui, note) = catalog_meta(&config);
        if !available {
            continue;
        }
        let default_config = config_value(&config);
        let kind = default_config
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        kinds.push(KindJson {
            kind,
            label: config.kind_label(),
            group: ui.group,
            group_label: ui.group_label,
            synthetic: ui.synthetic,
            creatable: ui.creatable,
            needs_pick: ui.needs_pick.to_vec(),
            help: ui.help,
            default_config,
            engine_owned,
            note,
            fields: catalog_fields(&config),
        });
    }
    SourceKindsJson {
        count: kinds.len(),
        kinds,
    }
}

/// Every source kind the engine can create on this platform, as
/// `{"kinds":[{"kind","label","group","group_label","synthetic","creatable","needs_pick",
/// "help","default","engine_owned","fields":[...]}],"count":N}`.
///
/// The list is derived from `ferrous_core::SourceConfig` (the macro is an exhaustive match), so
/// a variant the engine cannot run on this platform (display/window/game/application audio off
/// Windows) is absent rather than offered and then refused. `default` is a complete, valid
/// `SourceConfig`; `fields` carries `name`, `label`, `type`, optional `min`/`max`/`step`/`unit`,
/// `default`, `options`, `source`, `accept`/`url` for paths, `optional`, `secret`, `address` and
/// `id_field` so a shell can generate an editor without a second table. `group`/`group_label` are
/// the Add Source section key and title (sections follow the order of their first kind);
/// `creatable` is `immediate` or `pick-first`, and `needs_pick` names the fields a pick-first kind
/// must fill before it can be created.
///
/// This call reads no engine state and is cheap; it only validates the handle.
///
/// # Safety
/// `handle` must be null or live; `out` must be null or writable for one `char*`.
#[no_mangle]
pub unsafe extern "C" fn ferrous_source_kinds_json(
    handle: *mut FerrousEngine,
    out: *mut *mut c_char,
) -> FerrousCode {
    begin();
    guard(|| {
        if let Err(code) = check_handle(handle) {
            return code;
        }
        write_json(out, &catalog())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn field<'a>(kind: &'a KindJson, name: &str) -> &'a FieldJson {
        kind.fields
            .iter()
            .find(|field| field.name == name)
            .unwrap_or_else(|| panic!("{} has no field {name}", kind.kind))
    }

    #[test]
    fn every_source_config_variant_is_in_the_catalog() {
        let catalog = catalog();
        let kinds: BTreeSet<&str> = catalog.kinds.iter().map(|k| k.kind.as_str()).collect();
        // `catalog_configs` is generated by the macro's exhaustive match; deserialising each
        // default back into a `SourceConfig` proves the JSON discriminator is the real one.
        for config in catalog_configs() {
            let (available, _, _, _) = catalog_meta(&config);
            if !available {
                continue;
            }
            let value = config_value(&config);
            let kind = value["kind"].as_str().expect("serde tag").to_string();
            assert!(
                kinds.contains(kind.as_str()),
                "{kind} missing from the catalog"
            );
            let parsed: SourceConfig =
                serde_json::from_value(value.clone()).expect("default is a valid SourceConfig");
            assert_eq!(parsed.kind_label(), config.kind_label());
        }
        assert_eq!(catalog.count, catalog.kinds.len());
    }

    #[test]
    fn every_kind_has_a_label_and_an_untagged_default() {
        for kind in catalog().kinds {
            assert!(!kind.label.is_empty());
            assert!(kind.default_config.is_object());
            assert_eq!(
                kind.default_config["kind"],
                Value::String(kind.kind.clone())
            );
            // A kind either has editable fields, or it is composed by the engine and says why it
            // has none. `group` is the second case: its transform is the transform section and its
            // members are the Sources tree, so an empty form is correct rather than a missing one.
            if kind.fields.is_empty() {
                assert!(kind.engine_owned, "{} has no editable fields", kind.kind);
                assert!(
                    kind.note.is_some(),
                    "{} has no fields and no explanation",
                    kind.kind
                );
            }
        }
    }

    #[test]
    fn the_editor_fields_cover_each_kind() {
        let kinds = catalog();
        let display = kinds
            .kinds
            .iter()
            .find(|k| k.kind == "display_capture")
            .unwrap();
        assert_eq!(field(display, "monitor_index").source, Some("monitors"));
        assert_eq!(field(display, "capture_cursor").field_type, "bool");
        assert_eq!(field(display, "capture_cursor").default, Some(json!(true)));
        assert_eq!(field(display, "max_fps").min, Some(0.0));
        assert_eq!(field(display, "max_fps").max, Some(240.0));

        let camera = kinds
            .kinds
            .iter()
            .find(|k| k.kind == "video_device")
            .unwrap();
        assert_eq!(field(camera, "device").source, Some("cameras"));
        assert!(field(camera, "resolution").optional);
        assert!(field(camera, "audio_device").optional);

        let window = kinds
            .kinds
            .iter()
            .find(|k| k.kind == "window_capture")
            .unwrap();
        assert_eq!(field(window, "title_contains").source, Some("windows"));

        let app = kinds
            .kinds
            .iter()
            .find(|k| k.kind == "application_audio")
            .unwrap();
        assert_eq!(field(app, "process").source, Some("windows.process_name"));

        let text = kinds.kinds.iter().find(|k| k.kind == "text").unwrap();
        assert_eq!(
            field(text, "align").options.as_deref(),
            Some(&["Left", "Center", "Right"][..])
        );

        // Text's model stores `outline` as a (colour, width) pair; the `outline` field carries
        // both halves so the shell can build the two widgets from one entry.
        assert_eq!(field(text, "outline").field_type, "outline");
        assert_eq!(
            field(text, "outline").default,
            Some(json!({"bgra": [0, 0, 0, 255], "width": 0}))
        );
    }

    #[test]
    fn engine_owned_kinds_are_marked() {
        let kinds = catalog();
        let engine_owned: Vec<&str> = kinds
            .kinds
            .iter()
            .filter(|k| k.engine_owned)
            .map(|k| k.kind.as_str())
            .collect();
        assert_eq!(engine_owned, ["scene", "clone", "group"]);
    }

    #[test]
    fn the_catalog_carries_the_serde_discriminators() {
        let kinds = catalog();
        let discriminators: Vec<&str> = kinds.kinds.iter().map(|k| k.kind.as_str()).collect();
        for expected in ["browser", "color", "image", "media", "test_pattern", "text"] {
            assert!(
                discriminators.contains(&expected),
                "{expected} missing from {discriminators:?}"
            );
        }
        assert_eq!(
            kinds
                .kinds
                .iter()
                .filter(|k| k.kind == "display_capture")
                .count(),
            1
        );
    }

    #[test]
    fn monitor_json_has_geometry_and_a_source() {
        let monitor = MonitorInfo {
            index: 2,
            id: r"\\.\DISPLAY3".into(),
            name: "Test Panel".into(),
            device_name: r"\\.\DISPLAY3".into(),
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
            dpi: 144,
            primary: false,
            refresh_hz: 60,
        };
        let json = MonitorJson::from(&monitor);
        assert_eq!(json.index, 2);
        assert_eq!(json.friendly_name, "Test Panel");
        assert_eq!(json.x, -1920);
        assert_eq!(json.scale, 1.5);
        assert!(!json.primary);
        assert_eq!(json.source["kind"], "display_capture");
        assert_eq!(json.source["monitor_index"], 2);
        // The ready source carries the same identity the picker row describes.
        assert_eq!(json.source["display_id"]["device_name"], r"\\.\DISPLAY3");
        assert_eq!(json.monitor_path, None, "no topology in this unit test");
    }

    #[test]
    fn monitor_json_carries_the_topology_tiers_and_a_string_luid() {
        let monitor = MonitorInfo {
            index: 1,
            id: r"\\.\DISPLAY2".into(),
            name: "DELL U2720Q".into(),
            device_name: r"\\.\DISPLAY2".into(),
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            dpi: 96,
            primary: false,
            refresh_hz: 60,
        };
        let target = ferrous_capture::DisplayTarget {
            device_name: r"\\.\DISPLAY2".into(),
            path: Some(r"\\?\DISPLAY#GSM5B7F#5&1".into()),
            adapter_luid: Some(-0x0000_0001_2345_6789),
            target_id: Some(4352),
        };
        let json = MonitorJson::from_monitor(&monitor, &[target]);
        assert_eq!(
            json.monitor_path.as_deref(),
            Some(r"\\?\DISPLAY#GSM5B7F#5&1")
        );
        assert_eq!(json.adapter_luid.as_deref(), Some("-4886718345"));
        assert_eq!(json.target_id, Some(4352));
        assert_eq!(json.source["display_id"]["target_id"], 4352);
        assert_eq!(
            json.source["display_id"]["path"],
            r"\\?\DISPLAY#GSM5B7F#5&1"
        );
    }

    #[test]
    fn window_json_has_a_string_hwnd_and_a_title_source() {
        let window = WindowInfo {
            hwnd: 0x1a2b3c,
            title: "Notepad".into(),
            class: "Notepad".into(),
            process: "notepad.exe".into(),
            process_id: 42,
            capturable: true,
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        let json = WindowJson::from(&window);
        assert_eq!(json.hwnd, "0x1A2B3C");
        assert_eq!(json.process_name, "notepad.exe");
        assert_eq!(json.source["kind"], "window_capture");
        assert_eq!(json.source["title_contains"], "Notepad");
    }

    #[test]
    fn camera_json_uses_the_friendly_name_as_the_device() {
        let camera = CameraInfo {
            id: "Logitech BRIO".into(),
            name: "Logitech BRIO".into(),
            device_path: Some(r"\\?\usb#vid_046d".into()),
        };
        let json = CameraJson::from(&camera);
        assert_eq!(json.id, "Logitech BRIO");
        assert_eq!(json.source["kind"], "video_device");
        assert_eq!(json.source["device"], "Logitech BRIO");
        assert_eq!(json.source["device_path"], r"\\?\usb#vid_046d");
        assert!(json.source["resolution"].is_null());
        let mut list = [json];
        finish_cameras(&mut list);
        assert_eq!(list[0].key, r"\\?\usb#vid_046d");
    }

    #[test]
    fn two_identical_cameras_keep_distinct_keys_and_paths() {
        let first = CameraInfo {
            id: "USB Video Device".into(),
            name: "USB Video Device".into(),
            device_path: Some(r"\\?\usb#vid_1".into()),
        };
        let second = CameraInfo {
            id: "USB Video Device".into(),
            name: "USB Video Device".into(),
            device_path: Some(r"\\?\usb#vid_2".into()),
        };
        let mut list = [CameraJson::from(&first), CameraJson::from(&second)];
        finish_cameras(&mut list);
        assert_eq!(list[0].id, list[1].id, "the legacy mirror is the same name");
        assert_ne!(list[0].key, list[1].key, "the row key is the device path");
        assert!(list[0].duplicate_name && list[1].duplicate_name);
        assert_eq!(list[0].index, 0);
        assert_eq!(list[1].index, 1);
        assert_eq!(list[0].source["device_path"], r"\\?\usb#vid_1");
        assert_eq!(list[1].source["device_path"], r"\\?\usb#vid_2");
        // A device with no path still gets a unique key.
        let no_path = CameraInfo {
            id: "Generic".into(),
            name: "Generic".into(),
            device_path: None,
        };
        let mut list = [CameraJson::from(&no_path)];
        finish_cameras(&mut list);
        assert_eq!(list[0].key, "index:0");
        assert!(!list[0].duplicate_name);
    }

    #[test]
    fn every_kind_has_group_help_and_a_valid_creatable() {
        for kind in catalog().kinds {
            assert!(
                [
                    "video",
                    "audio",
                    "image_text_media",
                    "scene",
                    "plugins",
                    "network"
                ]
                .contains(&kind.group),
                "{} has group {}",
                kind.kind,
                kind.group
            );
            assert!(
                !kind.group_label.is_empty(),
                "{} has no group title",
                kind.kind
            );
            assert!(!kind.help.is_empty(), "{} has no help", kind.kind);
            assert!(
                kind.creatable == "immediate" || kind.creatable == "pick-first",
                "{} has creatable {}",
                kind.kind,
                kind.creatable
            );
            assert_eq!(
                kind.synthetic,
                kind.kind == "color" || kind.kind == "test_pattern"
            );
            if kind.creatable == "immediate" {
                assert!(kind.needs_pick.is_empty(), "{}", kind.kind);
            } else {
                assert!(!kind.needs_pick.is_empty(), "{}", kind.kind);
            }
        }
    }

    #[test]
    fn needs_pick_names_real_fields_and_creation_style_is_pinned() {
        let kinds = catalog();
        for kind in &kinds.kinds {
            for name in &kind.needs_pick {
                assert!(
                    kind.fields.iter().any(|field| field.name == *name),
                    "{} needs {name}, which it does not describe",
                    kind.kind
                );
            }
        }
        let creatable = |kind: &str| {
            kinds
                .kinds
                .iter()
                .find(|k| k.kind == kind)
                .unwrap_or_else(|| panic!("{kind} missing"))
                .creatable
        };
        for kind in [
            "display_capture",
            "dxgi_display_capture",
            "window_capture",
            "video_device",
            "image",
            "media",
            "scene",
            "clone",
            "browser",
            "link_receiver",
            "plugin",
            "obs_plugin",
            "application_audio",
        ] {
            assert_eq!(creatable(kind), "pick-first", "{kind}");
        }
        for kind in ["color", "test_pattern", "text", "game_capture"] {
            assert_eq!(creatable(kind), "immediate", "{kind}");
        }
    }

    #[test]
    fn groups_keep_catalog_order_and_have_one_title() {
        let kinds = catalog();
        let mut order: Vec<(&str, &str)> = Vec::new();
        for kind in &kinds.kinds {
            match order.last() {
                Some((key, title)) if *key == kind.group => assert_eq!(*title, kind.group_label),
                _ => order.push((kind.group, kind.group_label)),
            }
        }
        assert_eq!(
            order,
            [
                ("video", "Video capture"),
                ("audio", "Audio"),
                ("image_text_media", "Image, text, media"),
                ("scene", "Scene elements"),
                ("plugins", "Plugins"),
                ("network", "Network"),
            ]
        );
    }

    #[test]
    fn address_fields_pair_with_the_stable_id() {
        let kinds = catalog();
        let identity = |kind: &str, field_name: &str| {
            kinds
                .kinds
                .iter()
                .find(|k| k.kind == kind)
                .map(|k| field(k, field_name).id_field)
                .unwrap_or_else(|| panic!("{kind} missing"))
        };
        assert_eq!(
            identity("display_capture", "monitor_index"),
            Some("display_id")
        );
        assert_eq!(
            identity("dxgi_display_capture", "monitor_index"),
            Some("display_id")
        );
        assert_eq!(
            identity("window_capture", "title_contains"),
            Some("window_id")
        );
        assert_eq!(identity("video_device", "device"), Some("device_path"));
        // An address with no stable id still restarts the capture; it pairs with nothing.
        assert_eq!(identity("image", "path"), None);
        assert!(
            field(
                kinds.kinds.iter().find(|k| k.kind == "image").unwrap(),
                "path"
            )
            .address
        );
    }

    #[test]
    fn secret_and_accept_are_carried() {
        let kinds = catalog();
        let link = kinds
            .kinds
            .iter()
            .find(|k| k.kind == "link_receiver")
            .unwrap();
        assert!(field(link, "pin").secret);
        let image = kinds.kinds.iter().find(|k| k.kind == "image").unwrap();
        assert_eq!(
            field(image, "path").accept.as_deref(),
            Some(&["png", "jpg", "jpeg", "bmp", "gif", "webp", "ico"][..])
        );
        let text = kinds.kinds.iter().find(|k| k.kind == "text").unwrap();
        assert_eq!(
            field(text, "from_file").accept.as_deref(),
            Some(&["txt"][..])
        );
    }

    #[test]
    fn the_outline_default_is_the_shape_the_model_stores() {
        // E1 in DESIGN-SOURCE-EDITOR: the field widget shows {bgra,width}, the model stores the
        // pair [bgra,width]. The editor converts by `type`; this pins the conversion target.
        let wire = json!([[0, 0, 0, 255], 0]);
        let parsed: SourceConfig = serde_json::from_value(json!({
            "kind": "text", "text": "x", "from_file": null, "font": "", "size": 48.0,
            "bgra": [255, 255, 255, 255], "outline": wire,
            "background": [0, 0, 0, 0], "align": "Left", "wrap_width": 0
        }))
        .expect("the wire shape is the model shape");
        match parsed {
            SourceConfig::Text { outline, .. } => assert_eq!(outline, ([0, 0, 0, 255], 0)),
            other => panic!("wrong kind: {other:?}"),
        }
    }
}
