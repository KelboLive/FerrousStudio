//! Hosting a plugin's `IPlugView` inside a window the caller owns.
//!
//! Threading: a VST3 view must be created, attached, resized and removed on the thread that
//! owns its parent window. Everything here runs on the caller's thread; nothing is spawned.
//!
//! Attaching is only reachable from the ABI on Windows, but the code is platform-independent
//! so it is compiled and unit-tested everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper};

pub use crate::FerrousVst3ResizeFn as ResizeFn;

/// State shared with the plugin through `IPlugFrame`.
pub struct FrameState {
    cb: ResizeFn,
    user: usize,
    size: Mutex<(i32, i32)>,
    in_resize: AtomicBool,
}

impl FrameState {
    /// The last known editor size in device pixels.
    pub fn size(&self) -> (i32, i32) {
        *self.size.lock()
    }
}

struct Frame(Arc<FrameState>);

impl Class for Frame {
    type Interfaces = (IPlugFrame,);
}

impl IPlugFrameTrait for Frame {
    unsafe fn resizeView(&self, view: *mut IPlugView, new_size: *mut ViewRect) -> tresult {
        if new_size.is_null() {
            return kInvalidArgument;
        }
        let state = &self.0;
        // Never unwind into the plugin.
        let r = catch_unwind(AssertUnwindSafe(|| {
            let mut rect = unsafe { *new_size };
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            *state.size.lock() = (w, h);
            if let Some(cb) = state.cb {
                // SAFETY: the caller supplied cb/user together and guarantees they stay valid
                // while the editor is open.
                unsafe { cb(state.user as *mut c_void, w, h) };
            }
            // Tell the view its new size, as the protocol requires; ignore re-entrant calls
            // made by onSize itself.
            if !state.in_resize.swap(true, Ordering::Acquire) {
                if let Some(v) = unsafe { ComRef::from_raw(view) } {
                    unsafe { v.onSize(&mut rect) };
                }
                state.in_resize.store(false, Ordering::Release);
            }
        }));
        if r.is_ok() {
            kResultOk
        } else {
            kInternalError
        }
    }
}

/// An open editor view.
pub struct Editor {
    view: ComPtr<IPlugView>,
    frame: Option<ComPtr<IPlugFrame>>,
    state: Arc<FrameState>,
    open: bool,
}

/// Asks `controller` for its editor view.
pub fn create_view(controller: &ComPtr<IEditController>) -> Result<ComPtr<IPlugView>, String> {
    // SAFETY: plain COM call; the returned pointer is owned by us (or null).
    let raw = unsafe { controller.createView(ViewType::kEditor) };
    // SAFETY: `raw` is null or a new reference that we own.
    unsafe { ComPtr::<IPlugView>::from_raw(raw) }
        .ok_or_else(|| "the plugin has no editor".to_string())
}

impl Editor {
    /// Attaches `view` to `parent` (a native window handle) as platform type `platform`
    /// (`"HWND"` on Windows). `scale` is the content scale factor, `1.0` = 96 dpi.
    ///
    /// # Safety
    /// `parent` must be a valid window handle of the calling thread for as long as the editor
    /// is open, and `cb`/`user` must stay valid for the same time.
    pub unsafe fn attach(
        view: ComPtr<IPlugView>,
        parent: *mut c_void,
        platform: FIDString,
        scale: f32,
        cb: ResizeFn,
        user: *mut c_void,
    ) -> Result<Editor, String> {
        unsafe {
            if view.isPlatformTypeSupported(platform) != kResultTrue {
                return Err("the editor doesn't support this window type".into());
            }
            // Content scale goes in before attach, as the VST3 docs ask.
            if let Some(cs) = view.cast::<IPlugViewContentScaleSupport>() {
                let _ = cs.setContentScaleFactor(scale);
            }
            let mut rect: ViewRect = std::mem::zeroed();
            view.getSize(&mut rect);
            let state = Arc::new(FrameState {
                cb,
                user: user as usize,
                size: Mutex::new((rect.right - rect.left, rect.bottom - rect.top)),
                in_resize: AtomicBool::new(false),
            });
            let frame = ComWrapper::new(Frame(state.clone()))
                .to_com_ptr::<IPlugFrame>()
                .ok_or("could not create the editor frame")?;
            view.setFrame(frame.as_ptr());
            if view.attached(parent, platform) != kResultOk {
                view.setFrame(std::ptr::null_mut());
                return Err("the editor failed to attach to the window".into());
            }
            // Some plugins resize during attach; take the size they settled on.
            let mut rect: ViewRect = std::mem::zeroed();
            if view.getSize(&mut rect) == kResultOk {
                *state.size.lock() = (rect.right - rect.left, rect.bottom - rect.top);
            }
            Ok(Editor {
                view,
                frame: Some(frame),
                state,
                open: true,
            })
        }
    }

    pub fn state(&self) -> Arc<FrameState> {
        self.state.clone()
    }

    pub fn can_resize(&self) -> bool {
        // SAFETY: plain COM call.
        unsafe { self.view.canResize() == kResultTrue }
    }

    /// Resizes the view to `(w, h)` device pixels, honouring the plugin's constraints.
    /// Returns the size the plugin settled on.
    pub fn set_size(&self, w: i32, h: i32) -> (i32, i32) {
        let mut rect = ViewRect {
            left: 0,
            top: 0,
            right: w.max(1),
            bottom: h.max(1),
        };
        // SAFETY: plain COM calls with a valid rect.
        unsafe {
            if self.can_resize() {
                self.view.checkSizeConstraint(&mut rect);
                self.view.onSize(&mut rect);
            } else {
                self.view.getSize(&mut rect);
            }
        }
        let size = (rect.right - rect.left, rect.bottom - rect.top);
        *self.state.size.lock() = size;
        size
    }

    /// Changes the content scale factor. Returns `false` if the plugin can't rescale.
    pub fn set_scale(&self, scale: f32) -> bool {
        // SAFETY: plain COM call.
        unsafe {
            match self.view.cast::<IPlugViewContentScaleSupport>() {
                Some(cs) => cs.setContentScaleFactor(scale) == kResultOk,
                None => false,
            }
        }
    }

    /// Detaches the view. Safe to call twice.
    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        // SAFETY: plain COM calls, in the order the protocol requires.
        unsafe {
            self.view.removed();
            self.view.setFrame(std::ptr::null_mut());
        }
        self.frame = None;
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, Ordering::SeqCst};

    #[derive(Default)]
    struct Log {
        attached: AtomicI32,
        removed: AtomicI32,
        scale_milli: AtomicI32,
        on_size: AtomicI32,
        frame_set: AtomicI32,
    }

    struct MockView {
        log: Arc<Log>,
        resizable: bool,
        max_w: i32,
        frame: Mutex<usize>,
    }

    impl Class for MockView {
        type Interfaces = (IPlugView, IPlugViewContentScaleSupport);
    }

    impl IPlugViewTrait for MockView {
        unsafe fn isPlatformTypeSupported(&self, t: FIDString) -> tresult {
            let s = unsafe { std::ffi::CStr::from_ptr(t) };
            if s.to_bytes() == b"HWND" {
                kResultTrue
            } else {
                kResultFalse
            }
        }
        unsafe fn attached(&self, parent: *mut c_void, _t: FIDString) -> tresult {
            if parent.is_null() {
                return kInvalidArgument;
            }
            self.log.attached.fetch_add(1, SeqCst);
            kResultOk
        }
        unsafe fn removed(&self) -> tresult {
            self.log.removed.fetch_add(1, SeqCst);
            kResultOk
        }
        unsafe fn onWheel(&self, _d: f32) -> tresult {
            kResultFalse
        }
        unsafe fn onKeyDown(&self, _k: char16, _c: int16, _m: int16) -> tresult {
            kResultFalse
        }
        unsafe fn onKeyUp(&self, _k: char16, _c: int16, _m: int16) -> tresult {
            kResultFalse
        }
        unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
            unsafe {
                *size = ViewRect {
                    left: 0,
                    top: 0,
                    right: 400,
                    bottom: 300,
                }
            };
            kResultOk
        }
        unsafe fn onSize(&self, _s: *mut ViewRect) -> tresult {
            self.log.on_size.fetch_add(1, SeqCst);
            kResultOk
        }
        unsafe fn onFocus(&self, _s: TBool) -> tresult {
            kResultOk
        }
        unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
            *self.frame.lock() = frame as usize;
            self.log.frame_set.fetch_add(1, SeqCst);
            kResultOk
        }
        unsafe fn canResize(&self) -> tresult {
            if self.resizable {
                kResultTrue
            } else {
                kResultFalse
            }
        }
        unsafe fn checkSizeConstraint(&self, r: *mut ViewRect) -> tresult {
            let r = unsafe { &mut *r };
            if r.right - r.left > self.max_w {
                r.right = r.left + self.max_w;
            }
            kResultOk
        }
    }

    impl IPlugViewContentScaleSupportTrait for MockView {
        unsafe fn setContentScaleFactor(&self, f: f32) -> tresult {
            self.log.scale_milli.store((f * 1000.0) as i32, SeqCst);
            kResultOk
        }
    }

    fn mock(resizable: bool) -> (ComPtr<IPlugView>, Arc<Log>, ComWrapper<MockView>) {
        let log = Arc::new(Log::default());
        let w = ComWrapper::new(MockView {
            log: log.clone(),
            resizable,
            max_w: 800,
            frame: Mutex::new(0),
        });
        (w.to_com_ptr::<IPlugView>().unwrap(), log, w)
    }

    static PARENT: u8 = 0;
    fn parent() -> *mut c_void {
        std::ptr::addr_of!(PARENT) as *mut c_void
    }

    #[test]
    fn attach_applies_scale_then_size_and_close_detaches_once() {
        let (view, log, _keep) = mock(true);
        let mut ed = unsafe {
            Editor::attach(
                view,
                parent(),
                kPlatformTypeHWND,
                1.5,
                None,
                std::ptr::null_mut(),
            )
        }
        .unwrap();
        assert_eq!(log.attached.load(SeqCst), 1);
        assert_eq!(log.scale_milli.load(SeqCst), 1500);
        assert_eq!(ed.state().size(), (400, 300));
        ed.close();
        ed.close();
        drop(ed);
        assert_eq!(log.removed.load(SeqCst), 1);
        // setFrame(frame) on attach, setFrame(null) on close.
        assert_eq!(log.frame_set.load(SeqCst), 2);
    }

    #[test]
    fn unsupported_platform_is_refused_without_attaching() {
        let (view, log, _keep) = mock(true);
        let e = unsafe {
            Editor::attach(
                view,
                parent(),
                c"X11EmbedWindowID".as_ptr(),
                1.0,
                None,
                std::ptr::null_mut(),
            )
        };
        assert!(e.is_err());
        assert_eq!(log.attached.load(SeqCst), 0);
    }

    #[test]
    fn null_parent_fails_and_leaves_no_frame() {
        let (view, log, _keep) = mock(true);
        let e = unsafe {
            Editor::attach(
                view,
                std::ptr::null_mut(),
                kPlatformTypeHWND,
                1.0,
                None,
                std::ptr::null_mut(),
            )
        };
        assert!(e.is_err());
        assert_eq!(log.removed.load(SeqCst), 0);
    }

    #[test]
    fn set_size_honours_constraints_and_resizability() {
        let (view, log, _keep) = mock(true);
        let ed = unsafe {
            Editor::attach(
                view,
                parent(),
                kPlatformTypeHWND,
                1.0,
                None,
                std::ptr::null_mut(),
            )
        }
        .unwrap();
        assert!(ed.can_resize());
        assert_eq!(ed.set_size(600, 500), (600, 500));
        assert_eq!(ed.set_size(2000, 500), (800, 500));
        assert!(log.on_size.load(SeqCst) >= 2);

        let (view, _log, _keep2) = mock(false);
        let fixed = unsafe {
            Editor::attach(
                view,
                parent(),
                kPlatformTypeHWND,
                1.0,
                None,
                std::ptr::null_mut(),
            )
        }
        .unwrap();
        assert_eq!(fixed.set_size(600, 500), (400, 300));
    }

    #[test]
    fn scale_can_change_while_open() {
        let (view, log, _keep) = mock(true);
        let ed = unsafe {
            Editor::attach(
                view,
                parent(),
                kPlatformTypeHWND,
                1.0,
                None,
                std::ptr::null_mut(),
            )
        }
        .unwrap();
        assert!(ed.set_scale(2.0));
        assert_eq!(log.scale_milli.load(SeqCst), 2000);
    }

    static CB_SIZE: AtomicI32 = AtomicI32::new(0);
    unsafe extern "C" fn on_resize(user: *mut c_void, w: i32, h: i32) {
        assert_eq!(user as usize, 0x1234);
        CB_SIZE.store(w * 10_000 + h, SeqCst);
    }

    #[test]
    fn plugin_resize_request_reaches_the_callback_and_the_view() {
        let (view, log, keep) = mock(true);
        let ed = unsafe {
            Editor::attach(
                view,
                parent(),
                kPlatformTypeHWND,
                1.0,
                Some(on_resize),
                0x1234 as *mut c_void,
            )
        }
        .unwrap();
        let frame = *keep.frame.lock() as *mut IPlugFrame;
        let frame = unsafe { ComRef::from_raw(frame) }.expect("frame was set");
        let mut r = ViewRect {
            left: 0,
            top: 0,
            right: 640,
            bottom: 480,
        };
        let before = log.on_size.load(SeqCst);
        let ok = unsafe {
            frame.resizeView(
                ComPtr::<IPlugView>::as_ptr(&keep.to_com_ptr::<IPlugView>().unwrap()),
                &mut r,
            )
        };
        assert_eq!(ok, kResultOk);
        assert_eq!(CB_SIZE.load(SeqCst), 640 * 10_000 + 480);
        assert_eq!(log.on_size.load(SeqCst), before + 1);
        assert_eq!(ed.state().size(), (640, 480));
    }
}
