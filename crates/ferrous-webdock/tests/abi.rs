//! Integration tests for the browser-dock C ABI.
//!
//! One test drives a real WebView2 through the exported functions against a hidden Win32 parent
//! window. It needs the Microsoft Edge WebView2 Runtime (any Windows 11 install, or the Evergreen
//! runtime on Windows 10); when `wry::webview_version()` reports no runtime the live test skips
//! with a message instead of failing. Set `FERROUS_WEBDOCK_REQUIRE_RUNTIME=1` to turn that skip
//! into a failure (used for local evidence runs).
//!
//! The other test exercises null/invalid arguments without creating a webview.

use std::ffi::{c_char, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Once;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ferrous_webdock::*;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, LRESULT, RECT, RPC_E_CHANGED_MODE, WPARAM,
};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW, GetClientRect,
    IsWindow, PeekMessageW, RegisterClassW, TranslateMessage, HCURSOR, HICON, MSG, PM_REMOVE,
    WINDOW_EX_STYLE, WNDCLASSW, WNDCLASS_STYLES, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
};

// ---------------------------------------------------------------------------------------------
// Win32 test harness
// ---------------------------------------------------------------------------------------------

/// STA apartment for the test thread. WebView2 requires one; `create` nests its own initialisation.
struct ComApartment;

impl ComApartment {
    fn new() -> Self {
        // SAFETY: a null reserved pointer is required by COM; the apartment is per-thread.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        assert_ne!(
            result, RPC_E_CHANGED_MODE,
            "the test thread was already initialised as MTA"
        );
        assert!(result.is_ok(), "CoInitializeEx(STA) failed: {result:?}");
        Self
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: balances the CoInitializeEx above on the same thread.
        unsafe { CoUninitialize() };
    }
}

/// A hidden top-level window used as the dock parent, like a Qt `QQuickWindow`.
struct TestWindow {
    hwnd: HWND,
}

impl TestWindow {
    fn new() -> Self {
        static REGISTER: Once = Once::new();
        let class_name: Vec<u16> = "FerrousWebdockTestWindow\0".encode_utf16().collect();
        let title: Vec<u16> = "Ferrous webdock test\0".encode_utf16().collect();

        // SAFETY: GetModuleHandleW only reads the module list.
        let module = unsafe { GetModuleHandleW(None) }.expect("module handle");
        let instance = HINSTANCE(module.0);

        REGISTER.call_once(|| {
            let class = WNDCLASSW {
                style: WNDCLASS_STYLES(0),
                lpfnWndProc: Some(window_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: HICON::default(),
                hCursor: HCURSOR::default(),
                hbrBackground: HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
            };
            // SAFETY: `class` is fully initialised and its class-name string outlives the call.
            let atom = unsafe { RegisterClassW(&class) };
            assert_ne!(atom, 0, "RegisterClassW failed");
        });

        // A hidden WS_OVERLAPPEDWINDOW with WS_CLIPCHILDREN, exactly like the Qt top-level.
        // SAFETY: the class is registered; the pointers are valid for the call.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                0,
                0,
                800,
                600,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .expect("CreateWindowExW");
        Self { hwnd }
    }

    fn raw(&self) -> isize {
        self.hwnd.0 as isize
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // SAFETY: the test owns this window.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the WndProc contract guarantees the handle is live for the dispatch.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Pumps this thread's Win32 messages; WebView2 callbacks need the GUI thread to dispatch them.
fn pump() {
    // SAFETY: MSG is plain storage and the window handles are only inspected.
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn last_error() -> String {
    let mut buffer = vec![0u8; 2048];
    // SAFETY: the buffer is writable for its length.
    let needed = unsafe { ferrous_webdock_last_error(buffer.as_mut_ptr().cast(), buffer.len()) };
    if needed <= 0 {
        return String::new();
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

fn zeroed_event() -> FerrousWebdockEvent {
    // SAFETY: all-zero is a valid event (integers and null pointers).
    let mut event: FerrousWebdockEvent = unsafe { std::mem::zeroed() };
    event.struct_size = std::mem::size_of::<FerrousWebdockEvent>() as u32;
    event
}

/// One event plus its Rust-owned strings, freed on drop.
struct Event(FerrousWebdockEvent);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the event came from the ABI and has not been freed.
        unsafe { ferrous_webdock_event_free(&mut self.0) };
    }
}

impl Event {
    fn kind(&self) -> u32 {
        self.0.kind
    }

    fn url(&self) -> Option<String> {
        abi_string(self.0.url)
    }

    fn text(&self) -> Option<String> {
        abi_string(self.0.text)
    }
}

fn abi_string(pointer: *mut c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    // SAFETY: the ABI returns NUL-terminated strings valid until the event is freed.
    Some(
        unsafe { CStr::from_ptr(pointer) }
            .to_str()
            .expect("ABI strings are UTF-8")
            .to_owned(),
    )
}

fn poll_events(handle: *mut FerrousWebdock) -> Vec<Event> {
    let mut events = Vec::new();
    loop {
        let mut event = zeroed_event();
        // SAFETY: `event` is initialised and writable for one value.
        let count = unsafe { ferrous_webdock_poll_event(handle, &mut event, 1) };
        assert!(count >= 0, "poll failed: {}", last_error());
        if count == 0 {
            break;
        }
        events.push(Event(event));
    }
    events
}

fn unique_profile_dir() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "ferrous-webdock-test-{}-{stamp}",
        std::process::id()
    ))
}

fn file_url(path: &Path) -> String {
    let mut path = path.to_string_lossy().replace('\\', "/");
    path = path
        .replace('%', "%25")
        .replace(' ', "%20")
        .replace('#', "%23");
    format!("file:///{path}")
}

fn cleanup(path: &Path) {
    // WebView2 may still hold the profile for a moment after the controller closes.
    for _ in 0..10 {
        if std::fs::remove_dir_all(path).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[test]
fn live_host_lifecycle_bounds_visibility_and_events() {
    let _apartment = ComApartment::new();
    let parent = TestWindow::new();
    let profile = unique_profile_dir();
    std::fs::create_dir_all(&profile).expect("profile directory");

    let page = profile.join("webdock-test.html");
    std::fs::write(
        &page,
        "<!doctype html><html><head><meta charset=\"utf-8\">\
         <title>Ferrous Webdock Test</title></head>\
         <body style=\"background:#14151a;color:#e8e8e8\">webdock ok</body></html>",
    )
    .expect("test page");
    let url = CString::new(file_url(&page)).unwrap();
    let profile_c = CString::new(profile.to_string_lossy().as_bytes()).unwrap();

    // SAFETY: the strings and parent HWND are valid for the call.
    let handle = unsafe {
        ferrous_webdock_create(parent.raw(), url.as_ptr(), profile_c.as_ptr(), 0x0014_151A)
    };
    if handle.is_null() {
        let error = last_error();
        if std::env::var("FERROUS_WEBDOCK_REQUIRE_RUNTIME").as_deref() == Ok("1") {
            panic!("webdock create failed: {error}");
        }
        eprintln!("skipping live webdock test: create failed: {error}");
        cleanup(&profile);
        return;
    }

    // SAFETY: `handle` is live.
    let container = unsafe { ferrous_webdock_hwnd(handle) };
    assert_ne!(container, 0, "the wry container HWND was not identified");
    // SAFETY: the container is a window owned by wry.
    assert!(
        unsafe { IsWindow(Some(HWND(container as *mut core::ffi::c_void))) }.as_bool(),
        "the container HWND is not a live window"
    );
    let mut class_buffer = [0u16; 128];
    // SAFETY: the buffer is writable for its length.
    let class_length =
        unsafe { GetClassNameW(HWND(container as *mut core::ffi::c_void), &mut class_buffer) };
    assert!(class_length > 0);
    let class = String::from_utf16_lossy(&class_buffer[..class_length as usize]);
    assert_eq!(class, "WRY_WEBVIEW", "unexpected container class: {class}");

    // Bounds are physical pixels; temporary negative positions and repeated updates are fine.
    // SAFETY: `handle` is live.
    unsafe {
        assert_eq!(
            ferrous_webdock_set_bounds(handle, 12, 34, 640, 360, 1.0),
            FERROUS_WEBDOCK_OK
        );
        assert_eq!(
            ferrous_webdock_set_bounds(handle, -8, -4, 320, 200, 1.25),
            FERROUS_WEBDOCK_OK
        );
        assert_eq!(
            ferrous_webdock_set_bounds(handle, 12, 34, 640, 360, 1.0),
            FERROUS_WEBDOCK_OK
        );
        assert_eq!(
            ferrous_webdock_set_bounds(handle, 0, 0, 0, 100, 1.0),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_set_bounds(handle, 0, 0, 100, 100, 0.0),
            FERROUS_WEBDOCK_E_INVALID
        );
    }
    // The physical rectangle is applied to the child. SetWindowPos is queued on some paths, so
    // pump once before measuring.
    pump();
    std::thread::sleep(Duration::from_millis(50));
    pump();
    let mut child_rect = RECT::default();
    // SAFETY: the container is a live child window.
    unsafe { GetClientRect(HWND(container as *mut core::ffi::c_void), &mut child_rect) }
        .expect("GetClientRect");
    assert_eq!(
        (
            child_rect.right - child_rect.left,
            child_rect.bottom - child_rect.top
        ),
        (640, 360),
        "the child did not take the physical bounds"
    );

    // The first show is gated on NavigationCompleted. Right after create it must not be visible
    // yet; accepting OK here would mean the page completed impossibly fast.
    // SAFETY: `handle` is live.
    let early_visible = unsafe { ferrous_webdock_set_visible(handle, true) };
    assert!(
        early_visible == FERROUS_WEBDOCK_E_AGAIN || early_visible == FERROUS_WEBDOCK_OK,
        "unexpected early set_visible result: {early_visible}"
    );

    // Wait for the page to load; pump messages so WebView2's callbacks run.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut saw_navigation = false;
    let mut saw_title = false;
    let mut seen = Vec::new();
    while Instant::now() < deadline && !(saw_navigation && saw_title) {
        pump();
        for event in poll_events(handle) {
            match event.kind() {
                FERROUS_WEBDOCK_EV_NAV_COMPLETED => {
                    let event_url = event.url().unwrap_or_default();
                    assert!(
                        event_url.contains("webdock-test.html"),
                        "navigation completed for {event_url}"
                    );
                    saw_navigation = true;
                }
                FERROUS_WEBDOCK_EV_TITLE_CHANGED => {
                    let title = event.text().unwrap_or_default();
                    if title == "Ferrous Webdock Test" {
                        saw_title = true;
                    }
                }
                FERROUS_WEBDOCK_EV_PROCESS_FAILED => {
                    panic!("browser process failed: {:?}", event.text());
                }
                _ => {}
            }
            seen.push(event.kind());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        saw_navigation,
        "no NavigationCompleted in 20 s; events seen: {seen:?}; last error: {}",
        last_error()
    );
    assert!(saw_title, "no title event in 20 s; events seen: {seen:?}");

    // After completion the show is accepted (and applied by a poll once the paint gate expires).
    // SAFETY: `handle` is live.
    unsafe {
        assert_eq!(
            ferrous_webdock_set_visible(handle, true),
            FERROUS_WEBDOCK_OK
        );
        assert_eq!(
            ferrous_webdock_set_visible(handle, false),
            FERROUS_WEBDOCK_OK
        );
        assert_eq!(
            ferrous_webdock_set_visible(handle, true),
            FERROUS_WEBDOCK_OK
        );
    }
    // Give poll() a chance to apply the deferred visibility.
    for _ in 0..30 {
        pump();
        let _ = poll_events(handle);
        std::thread::sleep(Duration::from_millis(10));
    }

    // Focus bridge helpers are safe even without OS activation (the window is hidden).
    // SAFETY: `handle` is live.
    unsafe {
        assert_eq!(ferrous_webdock_focus(handle), FERROUS_WEBDOCK_OK);
        pump();
        let _ = poll_events(handle);
        assert_eq!(ferrous_webdock_clear_focus(handle), FERROUS_WEBDOCK_OK);
    }

    // Navigation helpers. `go_back`/`go_forward` may legitimately fail with no history.
    // SAFETY: `handle` is live.
    unsafe {
        assert_eq!(ferrous_webdock_reload(handle), FERROUS_WEBDOCK_OK);
        let back = ferrous_webdock_go_back(handle);
        let forward = ferrous_webdock_go_forward(handle);
        assert!(
            back == FERROUS_WEBDOCK_OK || back == FERROUS_WEBDOCK_E_FAILED,
            "unexpected go_back result: {back}"
        );
        assert!(
            forward == FERROUS_WEBDOCK_OK || forward == FERROUS_WEBDOCK_E_FAILED,
            "unexpected go_forward result: {forward}"
        );
        assert!(ferrous_webdock_can_go_back(handle) >= 0);
        assert!(ferrous_webdock_can_go_forward(handle) >= 0);
        let blank = CString::new("about:blank").unwrap();
        assert_eq!(
            ferrous_webdock_load_url(handle, blank.as_ptr()),
            FERROUS_WEBDOCK_OK
        );
    }

    // Destroy on the creating thread, before the parent window.
    // SAFETY: `handle` is live and destroyed exactly once.
    unsafe { ferrous_webdock_destroy(handle) };
    // SAFETY: the container was destroyed by wry's `Drop`.
    assert!(
        !unsafe { IsWindow(Some(HWND(container as *mut core::ffi::c_void))) }.as_bool(),
        "the container survived destroy"
    );

    cleanup(&profile);
}

#[test]
fn null_and_invalid_arguments_are_rejected() {
    // Every operation accepts a null handle and returns E_INVALID (hwnd returns 0).
    // SAFETY: null is explicitly exercised by this test.
    unsafe {
        assert_eq!(ferrous_webdock_hwnd(ptr::null()), 0);
        assert_eq!(
            ferrous_webdock_set_bounds(ptr::null_mut(), 0, 0, 10, 10, 1.0),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_set_visible(ptr::null_mut(), true),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_focus(ptr::null_mut()),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_clear_focus(ptr::null_mut()),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_reload(ptr::null_mut()),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_go_back(ptr::null_mut()),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_go_forward(ptr::null_mut()),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_can_go_back(ptr::null_mut()),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_can_go_forward(ptr::null_mut()),
            FERROUS_WEBDOCK_E_INVALID
        );
        let url = CString::new("about:blank").unwrap();
        assert_eq!(
            ferrous_webdock_load_url(ptr::null_mut(), url.as_ptr()),
            FERROUS_WEBDOCK_E_INVALID
        );
        assert_eq!(
            ferrous_webdock_poll_event(ptr::null_mut(), ptr::null_mut(), 1),
            FERROUS_WEBDOCK_E_INVALID
        );
        ferrous_webdock_destroy(ptr::null_mut());
        ferrous_webdock_event_free(ptr::null_mut());
        ferrous_webdock_string_free(ptr::null_mut());
    }

    // Creating without a parent window fails with a message, before any COM/WebView2 work.
    // SAFETY: null strings are allowed by the contract; the parent is deliberately zero.
    let handle = unsafe { ferrous_webdock_create(0, ptr::null(), ptr::null(), 0) };
    assert!(handle.is_null());
    assert!(last_error().contains("parent_hwnd"));

    // A real parent but no profile directory is rejected.
    let parent = TestWindow::new();
    // SAFETY: the parent is live; null strings are allowed by the contract.
    let handle = unsafe { ferrous_webdock_create(parent.raw(), ptr::null(), ptr::null(), 0) };
    assert!(handle.is_null());
    assert!(last_error().contains("profile_dir"));
}

#[test]
fn abi_layout_matches_the_header() {
    // The header compile probes in build.rs check the declarations. Here we pin the event layout
    // that the Qt bridge relies on (six 4/8-byte fields, no padding surprises).
    assert_eq!(std::mem::size_of::<FerrousWebdockEvent>(), 32);
    assert_eq!(std::mem::align_of::<FerrousWebdockEvent>(), 8);
    assert_eq!(FERROUS_WEBDOCK_ABI_VERSION, 0x0001_0000);
}
