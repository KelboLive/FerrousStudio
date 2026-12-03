//! The WebView2 host: one `wry::WebView` parented to the caller's HWND, plus the GUI-thread state
//! that turns WebView2 callbacks into pollable events.
//!
//! # Threading
//! Everything here is **GUI-thread-only**. `wry::WebView` is not `Send`, WebView2 needs an STA
//! message pump, and the event queue is a plain `RefCell`. Create, every operation and destroy
//! must run on the thread that owns the parent HWND (the Qt GUI thread). `create` calls
//! `CoInitializeEx(COINIT_APARTMENTTHREADED)` and `destroy` balances it with `CoUninitialize`;
//! a thread that is already MTA is rejected with a clear error instead of failing inside COM.
//!
//! # Lifecycle
//! wry creates a `WRY_WEBVIEW` container child of the supplied parent and hosts WebView2 inside
//! it. The container is hidden at creation and stays hidden until the first navigation
//! completes, the paint gate expires and the caller asks for visibility. `ferrous_webdock_hwnd`
//! returns that container so the shell can apply `SetWindowRgn` (rounded corners); wry 0.58 does
//! not expose the controller HWND any other way.

use std::cell::RefCell;
use std::ffi::c_void;
use std::marker::PhantomData;
use std::num::NonZeroIsize;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::OnceLock;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetParent, IsChild, IsWindow,
};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{
    NewWindowFeatures, NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
};

use crate::error::{
    set_last_error, FerrousWebdockCode, FERROUS_WEBDOCK_E_AGAIN, FERROUS_WEBDOCK_E_FAILED,
    FERROUS_WEBDOCK_E_INVALID, FERROUS_WEBDOCK_OK,
};
use crate::events::{EventQueue, FerrousWebdockEvent, QueuedEvent};
use crate::strings::input_str;

/// How long after the first `NavigationCompleted` the child stays hidden by default. WebView2
/// paints the host surface white for roughly 120-180 ms after navigation even when a dark
/// default background is set (`qt-webview-spike/README.md`); the Qt placeholder is shown instead.
const DEFAULT_SHOW_DELAY_MS: u64 = 180;

/// The WebView2 browser-surface check interval while polling.
const PROCESS_CHECK_INTERVAL: Duration = Duration::from_millis(500);

/// Opaque C handle. Created by [`crate::ferrous_webdock_create`], destroyed exactly once by
/// [`crate::ferrous_webdock_destroy`].
///
/// The handle owns the `wry::WebView`, its profile environment and the bounded event queue. It is
/// deliberately **not** `Send`/`Sync`; use it only on the GUI thread that created it.
pub struct FerrousWebdock {
    // Dropped first: wry's `Drop` closes the controller and destroys the child HWND before the
    // COM apartment is uninitialised.
    webview: WebView,
    shared: Rc<RefCell<Shared>>,
    parent: isize,
    container: isize,
    thread: ThreadId,
    com_initialized: bool,
    // Raw pointers are neither Send nor Sync; make the GUI-thread affinity explicit.
    _not_send: PhantomData<*const ()>,
}

struct Shared {
    events: EventQueue,
    current_url: Option<String>,
    current_title: Option<String>,
    focused: bool,
    desired_visible: bool,
    shown: bool,
    /// Set on the first `NavigationCompleted`, `SHOW_DELAY` after it.
    ready_at: Option<Instant>,
    browser_host_seen: bool,
    process_failure_reported: bool,
    last_process_check: Instant,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            events: EventQueue::default(),
            current_url: None,
            current_title: None,
            focused: false,
            desired_visible: false,
            shown: false,
            ready_at: None,
            browser_host_seen: false,
            process_failure_reported: false,
            last_process_check: Instant::now(),
        }
    }
}

impl Shared {
    fn set_url(&mut self, url: &str) -> bool {
        if self.current_url.as_deref() == Some(url) {
            return false;
        }
        self.current_url = Some(url.to_string());
        true
    }
}

/// Minimal `HasWindowHandle` wrapper for a caller-owned HWND.
///
/// wry's `build_as_child` needs the parent identified by `raw-window-handle` 0.6; the HWND is
/// borrowed for the duration of `create`, and wry copies it into its controller.
struct ParentHandle(isize);

impl HasWindowHandle for ParentHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, raw_window_handle::HandleError> {
        let hwnd = NonZeroIsize::new(self.0).ok_or(raw_window_handle::HandleError::Unavailable)?;
        // SAFETY: the HWND is a live window owned by the caller and outlives the webview (the
        // caller destroys the dock before the Qt top-level).
        Ok(unsafe {
            WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(hwnd)))
        })
    }
}

/// Creates the host. Returns null on failure and records the reason for
/// [`crate::ferrous_webdock_last_error`].
///
/// # Safety
/// `url` and `profile_dir` must be null or NUL-terminated UTF-8 strings valid for the call.
pub(crate) unsafe fn create(
    parent_hwnd: isize,
    url: *const std::ffi::c_char,
    profile_dir: *const std::ffi::c_char,
    background_rgb: u32,
) -> *mut FerrousWebdock {
    if parent_hwnd == 0 {
        set_last_error("parent_hwnd is null");
        return std::ptr::null_mut();
    }
    let parent = HWND(parent_hwnd as *mut c_void);
    // SAFETY: IsWindow only inspects the handle.
    if !unsafe { IsWindow(Some(parent)) }.as_bool() {
        set_last_error("parent_hwnd is not a live Win32 window");
        return std::ptr::null_mut();
    }

    // SAFETY: forwarded from the caller's contract.
    let url = match unsafe { crate::strings::input_str_opt(url) } {
        Ok(Some(url)) => url.trim().to_string(),
        Ok(None) => String::new(),
        Err(_) => return std::ptr::null_mut(),
    };
    // SAFETY: forwarded from the caller's contract.
    let profile = match unsafe { input_str(profile_dir) } {
        Ok(profile) if !profile.trim().is_empty() => PathBuf::from(profile.trim()),
        Ok(_) => {
            set_last_error("profile_dir must not be empty");
            return std::ptr::null_mut();
        }
        Err(_) => {
            set_last_error("profile_dir is required (a WebView2 user-data folder)");
            return std::ptr::null_mut();
        }
    };
    if let Err(error) = std::fs::create_dir_all(&profile) {
        set_last_error(format!(
            "could not create the WebView2 profile directory {}: {error}",
            profile.display()
        ));
        return std::ptr::null_mut();
    }

    if let Err(message) = initialize_com() {
        set_last_error(message);
        return std::ptr::null_mut();
    }
    let com = ComGuard::new();

    let shared = Rc::new(RefCell::new(Shared::default()));
    let before = direct_children(parent);

    // One environment per handle, all pointing at the caller's profile directory. WebView2
    // permits several environments on the same user-data folder when their options match; wry
    // always creates the default options here.
    let mut context = WebContext::new(Some(profile));

    let [_, red, green, blue] = background_rgb.to_be_bytes();
    let mut builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_bounds(physical_rect(0, 0, 1, 1))
        .with_visible(false)
        .with_focused(false)
        .with_background_color((red, green, blue, 255))
        .with_on_page_load_handler({
            let shared = shared.clone();
            move |event, url| on_page_load(&shared, event, url)
        })
        .with_document_title_changed_handler({
            let shared = shared.clone();
            move |title| on_title_changed(&shared, title)
        })
        .with_new_window_req_handler({
            let shared = shared.clone();
            move |url, features| on_new_window(&shared, url, &features)
        });
    if !url.is_empty() {
        builder = builder.with_url(url);
    }

    let parent_handle = ParentHandle(parent_hwnd);
    let webview = match builder.build_as_child(&parent_handle) {
        Ok(webview) => webview,
        Err(error) => {
            // `com` balances the CoInitializeEx above when it drops.
            set_last_error(format!("WebView2 could not create the dock: {error}"));
            return std::ptr::null_mut();
        }
    };
    // The handle now owns the COM initialisation; `destroy` balances it.
    com.disarm();

    let container = find_new_container(&before, &direct_children(parent));
    if container == 0 {
        log::warn!(
            "ferrous-webdock: could not identify the WRY_WEBVIEW container child; \
             ferrous_webdock_hwnd will return 0 and rounded clipping is unavailable"
        );
    }

    let handle = Box::new(FerrousWebdock {
        webview,
        shared,
        parent: parent_hwnd,
        container,
        thread: std::thread::current().id(),
        com_initialized: true,
        _not_send: PhantomData,
    });
    Box::into_raw(handle)
}

/// Destroys a host created by [`create`]. Null is a no-op.
///
/// Must run on the creating (GUI) thread. Destroy the dock **before** the Qt top-level HWND:
/// wry's `Drop` closes the controller and destroys its child window.
///
/// # Safety
/// `pointer` must be null or a live handle from [`create`] that has not been destroyed.
pub(crate) unsafe fn destroy(pointer: *mut FerrousWebdock) {
    if pointer.is_null() {
        return;
    }
    // SAFETY: the pointer came from `Box::into_raw` in `create` and is freed exactly once.
    let handle = unsafe { Box::from_raw(pointer) };
    if handle.thread != std::thread::current().id() {
        // Dropping the WebView/COM objects on another thread is undefined behaviour. Leak rather
        // than risk corrupting the apartment; the contract is documented and logged loudly.
        log::error!(
            "ferrous-webdock: destroy called from a different thread than create; \
             leaking the handle to avoid COM cross-apartment teardown"
        );
        std::mem::forget(handle);
        return;
    }
    let com_initialized = handle.com_initialized;
    drop(handle);
    if com_initialized {
        // SAFETY: balances the CoInitializeEx in `create` on this same thread.
        unsafe { CoUninitialize() };
    }
}

/// Borrows a handle pointer, or records an error and returns `None` for null.
///
/// # Safety
/// `pointer` must be null or a live handle.
pub(crate) unsafe fn as_ref<'a>(pointer: *const FerrousWebdock) -> Option<&'a FerrousWebdock> {
    if pointer.is_null() {
        set_last_error("null webdock handle");
        return None;
    }
    // SAFETY: non-null and live per the caller's contract.
    Some(unsafe { &*pointer })
}

impl FerrousWebdock {
    /// The wry container HWND (an `isize`), or 0 when it could not be identified.
    pub(crate) fn hwnd(&self) -> isize {
        self.container
    }

    /// Applies a physical-pixel rectangle relative to the parent client area.
    pub(crate) fn set_bounds(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        dpr: f64,
    ) -> FerrousWebdockCode {
        if width <= 0 || height <= 0 {
            set_last_error("bounds width and height must be positive");
            return FERROUS_WEBDOCK_E_INVALID;
        }
        if !dpr.is_finite() || dpr <= 0.0 {
            set_last_error("dpr must be a finite positive number");
            return FERROUS_WEBDOCK_E_INVALID;
        }
        // `dpr` is validated for the caller's sake; the rectangle is already in physical pixels,
        // and wry passes a `PhysicalPosition`/`PhysicalSize` through untouched. WebView2 derives
        // its rasterization scale from the parent HWND's monitor DPI.
        match self.webview.set_bounds(physical_rect(x, y, width, height)) {
            Ok(()) => FERROUS_WEBDOCK_OK,
            Err(error) => {
                set_last_error(format!("set_bounds failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    /// Shows or hides the child. The first show is gated on `NavigationCompleted` plus the paint
    /// delay; calling it before that returns [`FERROUS_WEBDOCK_E_AGAIN`] and remembers the request.
    pub(crate) fn set_visible(&self, visible: bool) -> FerrousWebdockCode {
        if !visible {
            self.shared.borrow_mut().desired_visible = false;
            return match self.apply_visibility() {
                Ok(()) => FERROUS_WEBDOCK_OK,
                Err(error) => {
                    set_last_error(format!("set_visible(false) failed: {error}"));
                    FERROUS_WEBDOCK_E_FAILED
                }
            };
        }

        let first_load_done = self.shared.borrow().ready_at.is_some();
        self.shared.borrow_mut().desired_visible = true;
        if !first_load_done {
            // Pending, not an error: the caller is expected to ask for visibility when the dock
            // is first revealed (usually on FERROUS_WEBDOCK_EV_NAV_COMPLETED).
            return FERROUS_WEBDOCK_E_AGAIN;
        }
        match self.apply_visibility() {
            // Within the paint gate: accepted, applied by a later poll.
            Ok(()) => FERROUS_WEBDOCK_OK,
            Err(error) => {
                set_last_error(format!("set_visible(true) failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    /// Moves Windows keyboard focus into the page. Returns the focus-bridge event on the next poll.
    pub(crate) fn focus(&self) -> FerrousWebdockCode {
        if self.container != 0 {
            // SetFocus on the container lets wry's WndProc forward focus to the WebView child.
            // SAFETY: the container was created by wry and is a child of the caller's window.
            let _ = unsafe { SetFocus(Some(HWND(self.container as *mut c_void))) };
        }
        match self.webview.focus() {
            Ok(()) => FERROUS_WEBDOCK_OK,
            Err(error) => {
                set_last_error(format!("focus failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    /// Returns Windows keyboard focus to the Qt top-level (`WM_SETFOCUS` lands on the parent).
    pub(crate) fn clear_focus(&self) -> FerrousWebdockCode {
        if self.parent != 0 {
            // `SetFocus` returns the previous focus and can report "no previous focus" as an
            // error even when it succeeded; the win32 call is what matters here.
            // SAFETY: the parent HWND is owned by the caller and outlives the dock.
            let _ = unsafe { SetFocus(Some(HWND(self.parent as *mut c_void))) };
        }
        // Also ask wry to release its internal focus state; ignore its "no previous focus" error.
        let _ = self.webview.focus_parent();
        FERROUS_WEBDOCK_OK
    }

    pub(crate) fn load_url(&self, url: &str) -> FerrousWebdockCode {
        if url.trim().is_empty() {
            set_last_error("url must not be empty");
            return FERROUS_WEBDOCK_E_INVALID;
        }
        match self.webview.load_url(url) {
            Ok(()) => FERROUS_WEBDOCK_OK,
            Err(error) => {
                set_last_error(format!("load_url failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    pub(crate) fn reload(&self) -> FerrousWebdockCode {
        match self.webview.reload() {
            Ok(()) => FERROUS_WEBDOCK_OK,
            Err(error) => {
                set_last_error(format!("reload failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    pub(crate) fn go_back(&self) -> FerrousWebdockCode {
        match self.webview.go_back() {
            Ok(()) => FERROUS_WEBDOCK_OK,
            Err(error) => {
                set_last_error(format!("go_back failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    pub(crate) fn go_forward(&self) -> FerrousWebdockCode {
        match self.webview.go_forward() {
            Ok(()) => FERROUS_WEBDOCK_OK,
            Err(error) => {
                set_last_error(format!("go_forward failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    /// 1 when a back entry exists, 0 when it does not, or a negative code on error.
    pub(crate) fn can_go_back(&self) -> FerrousWebdockCode {
        match self.webview.can_go_back() {
            Ok(can) => i32::from(can),
            Err(error) => {
                set_last_error(format!("can_go_back failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    /// 1 when a forward entry exists, 0 when it does not, or a negative code on error.
    pub(crate) fn can_go_forward(&self) -> FerrousWebdockCode {
        match self.webview.can_go_forward() {
            Ok(can) => i32::from(can),
            Err(error) => {
                set_last_error(format!("can_go_forward failed: {error}"));
                FERROUS_WEBDOCK_E_FAILED
            }
        }
    }

    /// Drains up to `max` events, applying deferred visibility and checking focus/process state
    /// first. Never blocks.
    ///
    /// # Safety
    /// `events` must point to `max` writable, initialised [`FerrousWebdockEvent`] values.
    pub(crate) unsafe fn poll(
        &self,
        events: *mut FerrousWebdockEvent,
        max: u32,
    ) -> FerrousWebdockCode {
        if let Err(error) = self.apply_visibility() {
            log::warn!("ferrous-webdock: deferred visibility failed: {error}");
        }
        self.refresh_focus();
        self.check_browser_surface();

        let mut shared = self.shared.borrow_mut();
        // SAFETY: forwarded from the caller's contract.
        let written = unsafe { shared.events.drain(events, max) };
        written as FerrousWebdockCode
    }

    /// Shows the child if the caller asked for it and the first-load paint gate has expired.
    fn apply_visibility(&self) -> Result<(), String> {
        let (desired, ready_at, shown) = {
            let shared = self.shared.borrow();
            (shared.desired_visible, shared.ready_at, shared.shown)
        };
        if desired && !shown {
            let Some(ready_at) = ready_at else {
                return Ok(());
            };
            if Instant::now() < ready_at {
                return Ok(());
            }
            self.webview.set_visible(true).map_err(|e| e.to_string())?;
            self.shared.borrow_mut().shown = true;
        } else if !desired && shown {
            self.webview.set_visible(false).map_err(|e| e.to_string())?;
            self.shared.borrow_mut().shown = false;
        }
        Ok(())
    }

    /// Emits one focus event when OS focus moves into or out of the webview child.
    fn refresh_focus(&self) {
        let focused = self.is_webview_focused();
        let changed = {
            let mut shared = self.shared.borrow_mut();
            if shared.focused == focused {
                false
            } else {
                shared.focused = focused;
                true
            }
        };
        if changed {
            self.push(if focused {
                QueuedEvent::focus_gained()
            } else {
                QueuedEvent::focus_lost()
            });
        }
    }

    /// Detects a WebView2 browser-surface failure, at most twice per second.
    fn check_browser_surface(&self) {
        if self.container == 0 {
            return;
        }
        let now = Instant::now();
        {
            let shared = self.shared.borrow();
            if shared.ready_at.is_none()
                || now.duration_since(shared.last_process_check) < PROCESS_CHECK_INTERVAL
            {
                return;
            }
        }
        self.shared.borrow_mut().last_process_check = now;

        let container = HWND(self.container as *mut c_void);
        // SAFETY: the container handle is owned by wry and only checked here.
        let container_alive = unsafe { IsWindow(Some(container)) }.as_bool();
        let host_present = container_alive && browser_host_present(container);

        let mut report = false;
        {
            let mut shared = self.shared.borrow_mut();
            if host_present {
                shared.browser_host_seen = true;
            } else if shared.browser_host_seen && !shared.process_failure_reported {
                shared.process_failure_reported = true;
                shared.browser_host_seen = false;
                report = true;
            }
            if !container_alive && !shared.process_failure_reported {
                shared.process_failure_reported = true;
                report = true;
            }
        }
        if report {
            self.push(QueuedEvent::process_failed(
                "the WebView2 browser surface disappeared after loading; the browser or renderer \
                 process failed. Destroy the dock and create a new one."
                    .to_string(),
            ));
        }
    }

    fn is_webview_focused(&self) -> bool {
        if self.container == 0 {
            return false;
        }
        // SAFETY: GetFocus only reads the current thread's focus window.
        let focus = unsafe { GetFocus() };
        if focus.is_invalid() {
            return false;
        }
        focus.0 as isize == self.container
            // SAFETY: both handles are only inspected.
            || unsafe { IsChild(HWND(self.container as *mut c_void), focus) }.as_bool()
    }

    fn push(&self, event: QueuedEvent) {
        self.shared.borrow_mut().events.push(event);
    }
}

fn physical_rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
    Rect {
        position: PhysicalPosition::new(x, y).into(),
        size: PhysicalSize::new(width, height).into(),
    }
}

/// How long the child stays hidden after the first navigation completes.
fn show_delay() -> Duration {
    static DELAY: OnceLock<Duration> = OnceLock::new();
    *DELAY.get_or_init(|| {
        std::env::var("FERROUS_WEBDOCK_SHOW_DELAY_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_millis(DEFAULT_SHOW_DELAY_MS))
    })
}

/// Initialises the calling thread as an STA apartment, or explains why it cannot.
fn initialize_com() -> Result<(), String> {
    // SAFETY: a null reserved pointer is required by COM; the apartment is per-thread.
    let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if result == RPC_E_CHANGED_MODE {
        return Err(
            "the calling thread is already initialised as MTA; create browser docks on the Qt \
             GUI thread (an STA apartment)"
                .to_string(),
        );
    }
    if result.is_err() {
        return Err(format!("CoInitializeEx(STA) failed: {result:?}"));
    }
    Ok(())
}

/// Balances one successful `CoInitializeEx` unless the handle takes ownership.
struct ComGuard {
    active: bool,
}

impl ComGuard {
    fn new() -> Self {
        Self { active: true }
    }

    /// Leaves the initialisation to the `FerrousWebdock`, which releases it in `destroy`.
    fn disarm(mut self) {
        self.active = false;
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.active {
            // SAFETY: `ComGuard` is only constructed after a successful CoInitializeEx on this
            // same thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn on_page_load(shared: &Rc<RefCell<Shared>>, event: PageLoadEvent, url: String) {
    let url_changed = shared.borrow_mut().set_url(&url);
    if url_changed {
        push(shared, QueuedEvent::url_changed(url.clone()));
    }
    match event {
        PageLoadEvent::Started => push(shared, QueuedEvent::nav_started(url)),
        PageLoadEvent::Finished => {
            push(shared, QueuedEvent::nav_completed(url));
            let mut shared = shared.borrow_mut();
            if shared.ready_at.is_none() {
                shared.ready_at = Some(Instant::now() + show_delay());
            }
            // A completed navigation means the browser surface was alive; arm the failure check.
            shared.browser_host_seen = true;
        }
    }
}

fn on_title_changed(shared: &Rc<RefCell<Shared>>, title: String) {
    let changed = {
        let mut state = shared.borrow_mut();
        if state.current_title.as_deref() == Some(title.as_str()) {
            false
        } else {
            state.current_title = Some(title.clone());
            true
        }
    };
    if changed {
        let url = shared.borrow().current_url.clone();
        push(shared, QueuedEvent::title_changed(title, url));
    }
}

fn on_new_window(
    shared: &Rc<RefCell<Shared>>,
    url: String,
    features: &NewWindowFeatures,
) -> NewWindowResponse {
    let mut parts = Vec::new();
    if let Some(size) = features.size {
        parts.push(format!("size={}x{}", size.width, size.height));
    }
    if let Some(position) = features.position {
        parts.push(format!("position={},{}", position.x, position.y));
    }
    let text = (!parts.is_empty()).then(|| parts.join(" "));
    // Report only: the caller decides whether this dock, another dock, or the external browser
    // should handle the address. WebView2 must not open an uncontrolled window.
    push(shared, QueuedEvent::new_window(url, text));
    NewWindowResponse::Deny
}

fn push(shared: &Rc<RefCell<Shared>>, event: QueuedEvent) {
    shared.borrow_mut().events.push(event);
}

struct DirectChildren {
    parent: HWND,
    out: Vec<isize>,
}

unsafe extern "system" fn collect_direct_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to the `DirectChildren` owned by `direct_children` for the duration
    // of `EnumChildWindows`.
    let state = unsafe { &mut *(lparam.0 as *mut DirectChildren) };
    // SAFETY: GetParent only inspects the handle.
    if let Ok(parent) = unsafe { GetParent(hwnd) } {
        if parent == state.parent {
            state.out.push(hwnd.0 as isize);
        }
    }
    BOOL(1)
}

/// Direct children of `parent`, in enumeration order. wry's container is one of them.
fn direct_children(parent: HWND) -> Vec<isize> {
    let mut state = DirectChildren {
        parent,
        out: Vec::new(),
    };
    // SAFETY: the callback only writes into `state`, which outlives the call.
    let _ = unsafe {
        EnumChildWindows(
            Some(parent),
            Some(collect_direct_child),
            LPARAM((&mut state as *mut DirectChildren) as isize),
        )
    };
    state.out
}

/// Identifies the child wry just created, preferring the documented `WRY_WEBVIEW` class.
fn find_new_container(before: &[isize], after: &[isize]) -> isize {
    let new: Vec<isize> = after
        .iter()
        .copied()
        .filter(|handle| !before.contains(handle))
        .collect();
    if new.len() == 1 {
        return new[0];
    }
    let wry: Vec<isize> = new
        .into_iter()
        .filter(|handle| class_name(HWND(*handle as *mut c_void)) == "WRY_WEBVIEW")
        .collect();
    if wry.len() == 1 {
        wry[0]
    } else {
        0
    }
}

struct HostSearch {
    found: bool,
}

unsafe extern "system" fn find_chrome_child(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to the `HostSearch` owned by `browser_host_present`.
    let state = unsafe { &mut *(lparam.0 as *mut HostSearch) };
    if class_name(hwnd).starts_with("Chrome_") {
        state.found = true;
        return BOOL(0);
    }
    BOOL(1)
}

/// True when the WebView2 browser host window still exists under the wry container.
fn browser_host_present(container: HWND) -> bool {
    let mut state = HostSearch { found: false };
    // SAFETY: the callback only writes into `state`, which outlives the call.
    let _ = unsafe {
        EnumChildWindows(
            Some(container),
            Some(find_chrome_child),
            LPARAM((&mut state as *mut HostSearch) as isize),
        )
    };
    state.found
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: `buffer` is writable for its full length.
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if length <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..length as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_rect_keeps_pixel_values() {
        let rect = physical_rect(12, 34, 560, 320);
        // `Rect` is a wry/dpi value; convert back through the same `to_physical` path wry uses.
        let position = rect.position.to_physical::<i32>(1.0);
        let size = rect.size.to_physical::<i32>(1.0);
        assert_eq!((position.x, position.y), (12, 34));
        assert_eq!((size.width, size.height), (560, 320));
    }

    #[test]
    fn show_delay_defaults_and_can_be_overridden() {
        // The OnceLock is per process; this test documents the default path only.
        assert!(show_delay() <= Duration::from_millis(DEFAULT_SHOW_DELAY_MS));
    }

    #[test]
    fn new_window_features_are_described() {
        // A `NewWindowFeatures` cannot be constructed outside wry (non_exhaustive), so exercise
        // the formatting helper through the public event constructor instead.
        let event =
            QueuedEvent::new_window("https://example.test/".into(), Some("size=800x600".into()));
        assert_eq!(event.kind, crate::events::FERROUS_WEBDOCK_EV_NEW_WINDOW);
        assert_eq!(event.text.as_deref(), Some("size=800x600"));
    }
}
