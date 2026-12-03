//! Event kinds, the flat `#[repr(C)]` event value and the bounded per-handle event queue.
//!
//! WebView2 callbacks (navigation, title, new window) run on the GUI thread while it pumps
//! messages. They only append to this queue; [`crate::ferrous_webdock_poll_event`] drains it, so
//! the caller never does COM work from a callback.
//!
//! ## Overflow
//! [`EVENT_QUEUE_CAPACITY`] events are buffered. When a new event does not fit, the *oldest* is
//! discarded and counted. The next poll returns one synthetic
//! [`FERROUS_WEBDOCK_EV_EVENTS_DROPPED`] event carrying the count in `status`, before the remaining
//! events, so overflow is never silent. Newest events are kept.

use std::collections::VecDeque;
use std::ffi::c_char;

use crate::error::{guard_void, FerrousWebdockCode, FERROUS_WEBDOCK_E_FAILED};
use crate::strings::{free_rust_string, optional_c_string};

/// A navigation started (`ContentLoading`); `url` is the target.
pub const FERROUS_WEBDOCK_EV_NAV_STARTED: u32 = 1;
/// The first/main document finished loading; `url` is the final URL. The crate is still hidden
/// until the paint gate expires and the caller asks for visibility.
pub const FERROUS_WEBDOCK_EV_NAV_COMPLETED: u32 = 2;
/// `text` is the new document title; `url` is the current page.
pub const FERROUS_WEBDOCK_EV_TITLE_CHANGED: u32 = 3;
/// The page URL changed; `url` is the new value. Emitted for loads (not same-document SPA/hash
/// changes, which wry 0.58 does not surface).
pub const FERROUS_WEBDOCK_EV_URL_CHANGED: u32 = 4;
/// Keyboard focus moved into the WebView2 child. Polling detects it; see the crate docs.
pub const FERROUS_WEBDOCK_EV_FOCUS_GAINED: u32 = 5;
/// Keyboard focus left the WebView2 child (for example after `ferrous_webdock_clear_focus`).
pub const FERROUS_WEBDOCK_EV_FOCUS_LOST: u32 = 6;
/// The page requested a new window (`window.open`, target=_blank). It was **denied**; `url` is the
/// requested address and `text` describes the requested size/position when the page supplied one.
/// The caller decides whether to load it in this dock, a new dock, or the external browser.
pub const FERROUS_WEBDOCK_EV_NEW_WINDOW: u32 = 7;
/// The WebView2 browser surface disappeared after having been live (browser/renderer process
/// failure). `text` is the diagnosis; `status` is [`FERROUS_WEBDOCK_E_FAILED`]. The dock cannot be
/// recovered in place: destroy it and create a new one.
pub const FERROUS_WEBDOCK_EV_PROCESS_FAILED: u32 = 8;
/// The event queue overflowed; `status` is the number of events discarded since the last warning.
pub const FERROUS_WEBDOCK_EV_EVENTS_DROPPED: u32 = 9;

/// Maximum number of events buffered inside one handle. A 60 Hz poll keeps this near empty.
pub(crate) const EVENT_QUEUE_CAPACITY: usize = 256;

/// One event, copied by value into the caller's storage.
///
/// `url` and `text` are UTF-8 Rust-owned strings; release them with
/// [`crate::ferrous_webdock_event_free`] (or `ferrous_webdock_string_free` on each pointer) before
/// reusing or overwriting the value. `flags` is reserved and currently 0.
#[repr(C)]
pub struct FerrousWebdockEvent {
    /// Set by the ABI to `sizeof(FerrousWebdockEvent)`. May be 0 on input to accept any version.
    pub struct_size: u32,
    /// One of `FERROUS_WEBDOCK_EV_*`.
    pub kind: u32,
    /// Reserved; always 0 for now.
    pub flags: u32,
    /// `0` normally, or a `FERROUS_WEBDOCK_E_*` code (process failure, dropped count).
    pub status: FerrousWebdockCode,
    /// Event-specific URL, or null.
    pub url: *mut c_char,
    /// Event-specific text (title, new-window features, failure diagnosis), or null.
    pub text: *mut c_char,
}

/// An event owned by the queue until it is written into the caller's array.
#[derive(Clone, Debug)]
pub(crate) struct QueuedEvent {
    pub(crate) kind: u32,
    pub(crate) flags: u32,
    pub(crate) status: FerrousWebdockCode,
    pub(crate) url: Option<String>,
    pub(crate) text: Option<String>,
}

impl QueuedEvent {
    fn new(
        kind: u32,
        status: FerrousWebdockCode,
        url: Option<String>,
        text: Option<String>,
    ) -> Self {
        Self {
            kind,
            flags: 0,
            status,
            url,
            text,
        }
    }

    pub(crate) fn nav_started(url: String) -> Self {
        Self::new(FERROUS_WEBDOCK_EV_NAV_STARTED, 0, Some(url), None)
    }

    pub(crate) fn nav_completed(url: String) -> Self {
        Self::new(FERROUS_WEBDOCK_EV_NAV_COMPLETED, 0, Some(url), None)
    }

    pub(crate) fn title_changed(title: String, url: Option<String>) -> Self {
        Self::new(FERROUS_WEBDOCK_EV_TITLE_CHANGED, 0, url, Some(title))
    }

    pub(crate) fn url_changed(url: String) -> Self {
        Self::new(FERROUS_WEBDOCK_EV_URL_CHANGED, 0, Some(url), None)
    }

    pub(crate) fn focus_gained() -> Self {
        Self::new(FERROUS_WEBDOCK_EV_FOCUS_GAINED, 0, None, None)
    }

    pub(crate) fn focus_lost() -> Self {
        Self::new(FERROUS_WEBDOCK_EV_FOCUS_LOST, 0, None, None)
    }

    pub(crate) fn new_window(url: String, features: Option<String>) -> Self {
        Self::new(FERROUS_WEBDOCK_EV_NEW_WINDOW, 0, Some(url), features)
    }

    pub(crate) fn process_failed(message: String) -> Self {
        Self::new(
            FERROUS_WEBDOCK_EV_PROCESS_FAILED,
            FERROUS_WEBDOCK_E_FAILED,
            None,
            Some(message),
        )
    }

    pub(crate) fn events_dropped(count: u64) -> Self {
        let status = count.min(FerrousWebdockCode::MAX as u64) as FerrousWebdockCode;
        Self::new(FERROUS_WEBDOCK_EV_EVENTS_DROPPED, status, None, None)
    }
}

/// A bounded FIFO owned by one handle. Not thread-safe: the handle is GUI-thread-only.
#[derive(Default)]
pub(crate) struct EventQueue {
    events: VecDeque<QueuedEvent>,
    dropped: u64,
    /// Set after a warning is returned; the next pop must return a real event so a permanently
    /// overrun queue cannot starve its consumers behind repeated warnings.
    warned: bool,
}

impl EventQueue {
    /// Appends one event, dropping the oldest queued event when full.
    pub(crate) fn push(&mut self, event: QueuedEvent) {
        if self.events.len() >= EVENT_QUEUE_CAPACITY {
            let _ = self.events.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }

    /// Removes the next event, or reports a coalesced overflow warning first.
    fn pop(&mut self) -> Option<QueuedEvent> {
        if self.dropped > 0 && !self.warned {
            self.warned = true;
            let dropped = std::mem::take(&mut self.dropped);
            return Some(QueuedEvent::events_dropped(dropped));
        }
        let event = self.events.pop_front();
        if event.is_some() {
            self.warned = false;
        }
        event
    }

    /// Number of queued events (tests only).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.events.len()
    }
}

/// Writes one queued event into the caller's struct.
pub(crate) fn write_event(out: &mut FerrousWebdockEvent, event: QueuedEvent) {
    out.struct_size = std::mem::size_of::<FerrousWebdockEvent>() as u32;
    out.kind = event.kind;
    out.flags = event.flags;
    out.status = event.status;
    out.url = optional_c_string(event.url.as_deref());
    out.text = optional_c_string(event.text.as_deref());
}

impl EventQueue {
    /// Drains up to `max` events into `out` and returns how many were written.
    ///
    /// # Safety
    /// `out` must point to `max` writable, initialised `FerrousWebdockEvent` values.
    pub(crate) unsafe fn drain(&mut self, out: *mut FerrousWebdockEvent, max: u32) -> u32 {
        let mut written = 0u32;
        while written < max {
            let Some(event) = self.pop() else {
                break;
            };
            let mut slot = FerrousWebdockEvent {
                struct_size: 0,
                kind: 0,
                flags: 0,
                status: 0,
                url: std::ptr::null_mut(),
                text: std::ptr::null_mut(),
            };
            write_event(&mut slot, event);
            // SAFETY: `out` points to `max` writable events per the caller's contract.
            unsafe { out.add(written as usize).write(slot) };
            written += 1;
        }
        written
    }
}

/// Frees the Rust-owned members of an event and resets it to the empty state.
///
/// Passing null is a no-op; calling it twice on the same event is safe because both pointers are
/// cleared. Free every event written by [`crate::ferrous_webdock_poll_event`].
///
/// # Safety
/// `event` must be null or a value written by this ABI whose members have not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn ferrous_webdock_event_free(event: *mut FerrousWebdockEvent) {
    guard_void(|| {
        if event.is_null() {
            return;
        }
        // SAFETY: non-null and writable per the caller's contract.
        let event = unsafe { &mut *event };
        // SAFETY: the pointers are Rust-owned and freed once.
        unsafe {
            free_rust_string(event.url);
            free_rust_string(event.text);
        }
        event.url = std::ptr::null_mut();
        event.text = std::ptr::null_mut();
        event.struct_size = 0;
        event.kind = 0;
        event.flags = 0;
        event.status = 0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_preserves_order() {
        let mut queue = EventQueue::default();
        queue.push(QueuedEvent::nav_started("one".into()));
        queue.push(QueuedEvent::nav_completed("two".into()));
        assert_eq!(
            queue.pop().expect("one").kind,
            FERROUS_WEBDOCK_EV_NAV_STARTED
        );
        assert_eq!(
            queue.pop().expect("two").kind,
            FERROUS_WEBDOCK_EV_NAV_COMPLETED
        );
        assert!(queue.pop().is_none());
    }

    #[test]
    fn overflow_keeps_the_newest_and_reports_the_drop() {
        let mut queue = EventQueue::default();
        for index in 0..(EVENT_QUEUE_CAPACITY + 1) {
            queue.push(QueuedEvent::url_changed(format!("page-{index}")));
        }
        assert_eq!(queue.len(), EVENT_QUEUE_CAPACITY);
        let warning = queue.pop().expect("overflow warning first");
        assert_eq!(warning.kind, FERROUS_WEBDOCK_EV_EVENTS_DROPPED);
        assert_eq!(warning.status, 1);
        let first = queue.pop().expect("oldest kept event");
        assert_eq!(first.url.as_deref(), Some("page-1"));
    }

    #[test]
    fn event_free_accepts_null_and_clears_strings() {
        // SAFETY: null is explicitly allowed.
        unsafe { ferrous_webdock_event_free(std::ptr::null_mut()) };

        let mut event = FerrousWebdockEvent {
            struct_size: 0,
            kind: 0,
            flags: 0,
            status: 0,
            url: crate::strings::owned_c_string("https://example.test/"),
            text: crate::strings::owned_c_string("title"),
        };
        // SAFETY: the strings are Rust-owned and freed once.
        unsafe { ferrous_webdock_event_free(&mut event) };
        assert!(event.url.is_null());
        assert!(event.text.is_null());
    }
}
