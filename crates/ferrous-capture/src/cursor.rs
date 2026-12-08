//! The mouse cursor for DXGI Desktop Duplication capture, as an image the compositor draws.
//!
//! Derived from OBS Studio's `plugins/win-capture/cursor-capture.c`
//! (<https://github.com/obsproject/obs-studio>), Copyright (C) the OBS authors,
//! licensed GPL-2.0-or-later. Ferrous Studio is GPL-3.0; the "or later" clause makes the two
//! compatible. See `THIRD-PARTY-NOTICES.md`.
//!
//! Desktop Duplication hands over the composed desktop *without* the pointer (the pointer is a
//! separate, hardware-composited plane), so a display capture has to draw it itself. [`CursorSource::poll`]
//! reads the OS cursor every capture tick — pointer-only ticks included — and hands the compositor
//! a small image plus the position:
//!
//! - `GetCursorInfo` every tick (a few microseconds) for position, visibility and the `HCURSOR`.
//! - The shape (and its pixel size) is re-read only when the `HCURSOR` or the size changes.
//!
//! ## Size: what Windows actually displays
//!
//! `GetIconInfo` returns the bitmap at the size of the cursor **resource** (typically 32x32,
//! already scaled to the primary display's DPI), not the size Windows draws. Windows draws the
//! pointer at `CursorBaseSize * monitorDpi / 96` physical pixels, where `CursorBaseSize` is the
//! accessibility pointer-size setting (`HKCU\Control Panel\Cursors`, 32 at 100 %, the slider's
//! values 48, 64, ... up to 256). This module renders the resource at exactly that size with
//! `DrawIconEx` into a 32-bpp DIB, so a 150 % monitor gets a 48x48 pointer and a 200 % one 64x64,
//! and a user who picked a bigger pointer gets that bigger pointer.
//!
//! The DPI is the captured monitor's effective DPI (`GetDpiForMonitor`), not the primary's: in a
//! mixed-DPI desktop the pointer size follows the monitor the source covers. The size inputs are
//! re-read at most once every [`SIZE_REFRESH`]; the expensive render happens only when the result
//! or the shape changes.
//!
//! `DrawIconEx` scales the real bitmap (the resource the user picked) and its output on a zeroed
//! 32-bpp DIB is **premultiplied** BGRA (GDI's `AC_SRC_OVER`), so the pixels are unpremultiplied
//! before they become a `VideoFrame` (which is straight-alpha BGRA). Colour cursors take this
//! path; a legacy colour cursor whose draw leaves no alpha (mask-only) falls back to the AND-mask
//! extraction below, scaled to the same size. A monochrome cursor has no colour bitmap and draws
//! with no alpha at all, so its AND/XOR masks are scaled and encoded directly.
//!
//! ## Hotspot
//!
//! The hotspot is stored in resource pixels; the displayed hotspot is
//! `round(hotspot * pixel_size / stored_size)`. The overlay draws the scaled image at
//! `screen_position - capture_origin - displayed_hotspot`, so it lands exactly where Windows puts
//! the pointer. (DrawIconEx places the image's upper-left corner at the requested point; it does
//! not use the hotspot, which is why it is scaled here.)
//!
//! ## Known limitations
//!
//! - **Animated cursors**: `DrawIconEx` draws the frame named by `istepIfAniCur`; Windows exposes
//!   no API for the frame currently animating (and `GetCursorInfo` keeps one handle), so the
//!   overlay shows frame 0 of a `.ani` cursor instead of stepping it. OBS' cursor capture is
//!   static for the same reason. Stepping it would mean parsing the `.ani` from the registry and
//!   running its own clock; not done.
//! - A cursor whose scheme sets a large resource but leaves `CursorBaseSize` at 32 is drawn at
//!   32 * dpi / 96, which may be smaller than the resource Windows chose. `CursorBaseSize` is the
//!   setting Windows' own pointer-size control writes.
//! - The bitmap is rendered at the monitor's effective DPI; per-monitor DPI *changes* are picked
//!   up within [`SIZE_REFRESH`] (the source's captured pixel size does not change with scaling).

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetDIBits, GetObjectW,
    ReleaseDC, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
    HDC, HMONITOR, RGBQUAD,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, HICON, ICONINFO,
};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// How often the pointer size inputs (the monitor DPI and `CursorBaseSize`) are re-read. A display
/// scaling change or a pointer-size change then re-renders the shape once, not once per tick.
const SIZE_REFRESH: Duration = Duration::from_secs(2);
/// The default pointer base size when `CursorBaseSize` cannot be read.
const DEFAULT_CURSOR_BASE: u32 = 32;
/// The largest pointer Windows can produce (the accessibility slider's top step).
const MAX_CURSOR_BASE: u32 = 256;

/// The visible part of a cursor shape after clipping it to the capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
struct Placement {
    /// Destination rectangle in the target.
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    /// Top-left of the visible part in the cursor bitmap.
    src_x: u32,
    src_y: u32,
}

/// Where the cursor lands in a capture of `target_size` whose top-left is at `origin` on the
/// desktop, clipped to that capture. `screen_pos` is the OS cursor position (physical pixels) and
/// `hotspot` the bitmap's hotspot, so the bitmap's top-left is `screen_pos - hotspot`.
///
/// A pure function: no OS calls, no GPU. `None` means the cursor is wholly outside the capture.
/// The compositor draws the image itself (so a partly visible cursor still draws its visible part
/// by clipping at the canvas edge); this is the testable placement rule the overlay follows.
#[allow(dead_code)]
fn placed_rect(
    screen_pos: (i32, i32),
    hotspot: (i32, i32),
    origin: (i32, i32),
    cursor_size: (u32, u32),
    target_size: (u32, u32),
) -> Option<Placement> {
    if cursor_size.0 == 0 || cursor_size.1 == 0 || target_size.0 == 0 || target_size.1 == 0 {
        return None;
    }
    // i64 so that a cursor far off-screen on a multi-monitor desktop cannot overflow.
    let x = i64::from(screen_pos.0) - i64::from(hotspot.0) - i64::from(origin.0);
    let y = i64::from(screen_pos.1) - i64::from(hotspot.1) - i64::from(origin.1);
    let left = x.max(0);
    let top = y.max(0);
    let right = (x + i64::from(cursor_size.0)).min(i64::from(target_size.0));
    let bottom = (y + i64::from(cursor_size.1)).min(i64::from(target_size.1));
    if right <= left || bottom <= top {
        return None;
    }
    Some(Placement {
        x: left as i32,
        y: top as i32,
        w: (right - left) as u32,
        h: (bottom - top) as u32,
        src_x: (left - x) as u32,
        src_y: (top - y) as u32,
    })
}

/// The physical pixel size the system draws the pointer at, for a monitor at `dpi` and the
/// accessibility base size.
///
/// Windows 10/11 render the cursor at `CursorBaseSize * dpi / 96` pixels (32 at 100 %, 48 at
/// 150 %, 64 at 200 % for the default base size; the pointer-size slider changes the base). The
/// result is rounded to nearest and kept inside what Windows can create (8..512).
fn cursor_pixel_size(base_size: u32, dpi: u32) -> u32 {
    let base = u64::from(base_size.clamp(8, MAX_CURSOR_BASE));
    let dpi = u64::from(dpi.clamp(48, 480));
    (((base * dpi + 48) / 96).clamp(8, 512)) as u32
}

/// The displayed hotspot for a resource rendered at `target` pixels from a `stored`-pixel bitmap.
///
/// Windows scales the pointer image and its hotspot together, so this is the same ratio:
/// `round(hotspot * target / stored)`. The overlay then draws at
/// `position - capture_origin - displayed_hotspot`.
fn scale_hotspot(hotspot: i32, stored: u32, target: u32) -> i32 {
    if stored == 0 {
        return hotspot.max(0);
    }
    let h = i64::from(hotspot);
    let half = i64::from(stored) / 2;
    ((h * i64::from(target) + half) / i64::from(stored)) as i32
}

/// The accessibility pointer-size base (`HKCU\Control Panel\Cursors\CursorBaseSize`), or `None`
/// when it is missing/unreadable. 32 is the system default; the Windows pointer-size slider writes
/// 32, 48, 64, ... up to 256.
fn cursor_base_size() -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` and `size` are correctly sized for a REG_DWORD; RegGetValueW writes at most
    // `size` bytes into `value`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Cursors"),
            w!("CursorBaseSize"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS && size == size_of::<u32>() as u32)
        .then_some(value)
        .filter(|v| (8..=MAX_CURSOR_BASE).contains(v))
}

/// One cursor shape, ready for the compositor: tightly packed, straight-alpha BGRA rows.
///
/// `Arc`-shared so the engine can tell a new shape from the last one by identity and cache its GPU
/// texture; a moving cursor with an unchanged shape reuses the same image.
pub struct CursorImage {
    /// Width in physical pixels: the size Windows draws the pointer at on the captured monitor.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
    /// The bitmap pixel the OS position points at (top-left is `position - hotspot`), in the same
    /// physical pixels as `width`/`height`.
    pub hotspot: (i32, i32),
    /// A monochrome cursor: the compositor must use the destination-inverting blend described in
    /// the module docs.
    pub invert: bool,
    pub pixels: Vec<u8>,
}

/// What the compositor draws: where the pointer is and what it looks like.
#[derive(Clone)]
pub struct CursorOverlay {
    /// The pointer's position in desktop (physical pixel) coordinates: the hotspot.
    pub position: (i32, i32),
    /// The capture's top-left on the desktop, so `position - origin - hotspot` is the image's
    /// top-left in capture pixels.
    pub origin: (i32, i32),
    pub image: Arc<CursorImage>,
}

/// What was last read from the OS. `handle` and `pixels` are compared on every tick; a change in
/// either (a new shape, a moved window between DPI scales, a pointer-size change) re-renders once.
#[derive(Clone, Copy, Default)]
struct Shape {
    handle: isize,
    pixels: u32,
}

/// Reads the Windows cursor for a DXGI desktop duplication and hands it to the compositor.
pub struct CursorSource {
    image: Option<Arc<CursorImage>>,
    shape: Shape,
    /// The captured monitor's effective DPI, re-read at most every [`SIZE_REFRESH`].
    dpi: u32,
    monitor: HMONITOR,
    /// `HKCU\...\CursorBaseSize` (or the last readable value), re-read with the DPI.
    base_size: u32,
    next_size_check: Instant,
    /// A shape that failed to load, and when to retry it. Without this a transient GDI failure would
    /// hide the cursor for as long as that handle lives.
    failed_handle: isize,
    next_retry: Instant,
    last_warn: Instant,
}

impl CursorSource {
    /// `dpi` is the captured monitor's effective DPI and `monitor` that monitor (for re-reading the
    /// DPI when display scaling changes).
    pub fn new(dpi: u32, monitor: HMONITOR) -> Self {
        let dpi = if dpi == 0 { 96 } else { dpi };
        Self {
            image: None,
            shape: Shape::default(),
            dpi,
            monitor,
            base_size: cursor_base_size().unwrap_or(DEFAULT_CURSOR_BASE),
            next_size_check: Instant::now() + SIZE_REFRESH,
            failed_handle: 0,
            next_retry: Instant::now(),
            last_warn: Instant::now(),
        }
    }

    /// The physical pixel size the pointer is drawn at this tick.
    fn pixel_size(&self) -> u32 {
        cursor_pixel_size(self.base_size, self.dpi)
    }

    /// Re-reads the two inputs at most once every [`SIZE_REFRESH`]. A change is picked up by
    /// `poll`'s `(handle, pixels)` cache key, which re-renders the shape once.
    fn refresh_size_inputs(&mut self) {
        let now = Instant::now();
        if now < self.next_size_check {
            return;
        }
        self.next_size_check = now + SIZE_REFRESH;
        let (mut x, mut y) = (0u32, 0u32);
        // SAFETY: plain query; a failure keeps the last known DPI.
        if unsafe { GetDpiForMonitor(self.monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_ok()
            && x > 0
        {
            self.dpi = x;
        }
        self.base_size = cursor_base_size().unwrap_or(self.base_size);
    }

    /// Reads the current OS cursor and returns it placed on `origin`'s capture, or `None` while it is
    /// hidden and before a shape has been read. The shape is refreshed only when the handle or the
    /// displayed pixel size changes.
    ///
    /// Called once per capture tick, including the pointer-only ticks that carry no new desktop
    /// image: that is what keeps the overlay moving on a static desktop.
    pub fn poll(&mut self, origin: (i32, i32)) -> Option<CursorOverlay> {
        self.refresh_size_inputs();
        let pixels = self.pixel_size();
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `ci` is a correctly sized CURSORINFO; GetCursorInfo only writes into it.
        if let Err(e) = unsafe { GetCursorInfo(&mut ci) } {
            self.warn_once(&format!("GetCursorInfo failed: {e}"));
            return None;
        }
        let showing = ci.flags.0 & CURSOR_SHOWING.0 != 0;
        if !showing || ci.hCursor.is_invalid() {
            return None;
        }
        let handle = ci.hCursor.0 as isize;
        if self.shape_is_stale(handle, pixels) {
            // A failed load is retried after a short backoff, but the last good image stays on
            // screen in the meantime (hiding the pointer on one transient GDI failure is worse).
            let waiting = handle == self.failed_handle && Instant::now() < self.next_retry;
            if !waiting {
                match load_shape_at(ci.hCursor.into(), pixels) {
                    Ok(shape) => {
                        self.image = Some(Arc::new(CursorImage {
                            width: shape.width,
                            height: shape.height,
                            hotspot: shape.hotspot,
                            invert: shape.monochrome,
                            pixels: shape.pixels,
                        }));
                        self.shape = Shape { handle, pixels };
                        self.failed_handle = 0;
                    }
                    Err(e) => self.fail_shape(handle, &format!("reading: {e}")),
                }
            }
        }
        let image = self.image.as_ref()?;
        Some(CursorOverlay {
            position: (ci.ptScreenPos.x, ci.ptScreenPos.y),
            origin,
            image: image.clone(),
        })
    }

    /// Whether the cached shape must be re-read for `(handle, pixels)`: a new cursor shape, or a
    /// new displayed size from a DPI / pointer-size change. Same handle and same size never re-read.
    fn shape_is_stale(&self, handle: isize, pixels: u32) -> bool {
        shape_is_stale(self.shape, handle, pixels)
    }

    fn fail_shape(&mut self, handle: isize, why: &str) {
        self.failed_handle = handle;
        self.next_retry = Instant::now() + Duration::from_secs(1);
        self.warn_once(&format!("shape {why}"));
    }

    fn warn_once(&mut self, message: &str) {
        if Instant::now() >= self.last_warn {
            log::warn!("cursor: {message}");
            self.last_warn = Instant::now() + Duration::from_secs(5);
        }
    }
}

/// The cache rule: a shape is re-read only when the cursor handle or the displayed pixel size
/// changes. Pure so it is unit-tested.
fn shape_is_stale(shape: Shape, handle: isize, pixels: u32) -> bool {
    handle != shape.handle || pixels != shape.pixels
}

/// A shape read from the OS: tightly packed straight-alpha BGRA rows at the displayed size.
struct LoadedShape {
    width: u32,
    height: u32,
    hotspot: (i32, i32),
    monochrome: bool,
    pixels: Vec<u8>,
}

/// Owns the bitmaps `GetIconInfo` created and deletes them on every exit path, including errors.
struct IconBitmaps(ICONINFO);

impl Drop for IconBitmaps {
    fn drop(&mut self) {
        for hbm in [self.0.hbmMask, self.0.hbmColor] {
            if !hbm.is_invalid() {
                // SAFETY: the bitmaps were created for us by GetIconInfo (which transfers their
                // ownership) and are not used after this drop.
                unsafe {
                    let _ = DeleteObject(hbm.into());
                }
            }
        }
    }
}

/// A screen DC, released on drop. Only needs to exist while GDI copies or draws a bitmap.
struct ScreenDc(HDC);

impl ScreenDc {
    fn new() -> Option<Self> {
        // SAFETY: GetDC(None) returns a DC for the whole screen, or a null/invalid handle which is
        // checked below. It is released exactly once by `Drop`.
        let hdc = unsafe { GetDC(None) };
        (!hdc.is_invalid()).then_some(Self(hdc))
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from GetDC(None) and is released exactly once here.
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

/// The raw 1-bpp mask bitmap: AND rows first, then XOR rows, top-down, DIB-padded rows.
struct Mask {
    width: u32,
    height: u32,
    stride: usize,
    bits: Vec<u8>,
}

impl Mask {
    /// True when the mask bit (1 = white) is set. Out-of-range reads are transparent.
    fn bit(&self, x: u32, y: u32) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let p = y as usize * self.stride * 8 + x as usize;
        self.bits
            .get(p / 8)
            .is_some_and(|b| (b >> (7 - p % 8)) & 1 != 0)
    }
}

/// Reads a cursor shape from `icon` at the physical size Windows would draw it.
fn load_shape_at(icon: HICON, target: u32) -> Result<LoadedShape, BoxError> {
    let mut ii = ICONINFO::default();
    // SAFETY: GetIconInfo fills `ii`, whose bitmaps are then owned by us and released by
    // `IconBitmaps`; `icon` stays valid for the call.
    unsafe { GetIconInfo(icon, &mut ii)? };
    let ii = IconBitmaps(ii);
    let ii = &ii.0;
    let (stored_w, stored_h) = stored_size(ii).ok_or("cursor: shape has no usable bitmap")?;
    let hotspot = (
        scale_hotspot(ii.xHotspot as i32, stored_w, target),
        scale_hotspot(ii.yHotspot as i32, stored_h, target),
    );

    // The resource already has the displayed size (a primary-DPI-sized bitmap on a monitor at the
    // same scale): read it exactly, without a GDI render round trip.
    if target == stored_w && target == stored_h {
        let mut shape = read_stored_shape(ii)?;
        shape.hotspot = hotspot;
        return Ok(shape);
    }

    if ii.hbmColor.is_invalid() {
        // Monochrome: DrawIconEx leaves no alpha for a mask-only cursor, so scale its AND/XOR
        // halves and keep the four-kind encoding (the compositor's inverting blend).
        let Some(dc) = ScreenDc::new() else {
            return Err("cursor: no screen DC".into());
        };
        let mask = read_mask(dc.0, ii.hbmMask).ok_or("cursor: shape has no usable bitmap")?;
        let scaled = scale_mask(&mask, target, target);
        return Ok(LoadedShape {
            width: target,
            height: target,
            hotspot,
            monochrome: true,
            pixels: monochrome_pixels(target, target, &scaled),
        });
    }

    // A colour cursor: let GDI scale the real resource (the bitmap the user's cursor scheme
    // selected, not a naive upscale of one size) and derive straight alpha from its premultiplied
    // output. `DrawIconEx` places the image's upper-left at (0,0), so the DIB is exactly the quad.
    if let Some(rendered) = render_colour(icon, target) {
        if has_alpha(&rendered) {
            return Ok(LoadedShape {
                width: target,
                height: target,
                hotspot,
                monochrome: false,
                pixels: rendered,
            });
        }
    }
    // A legacy colour cursor with no alpha: GDI used its AND mask and wrote no alpha. Read the
    // stored bitmap with the mask as alpha, then scale that.
    let stored = read_stored_shape(ii)?;
    Ok(LoadedShape {
        width: target,
        height: target,
        hotspot,
        monochrome: stored.monochrome,
        pixels: scale_bgra_nearest(&stored.pixels, stored.width, stored.height, target),
    })
}

/// The stored bitmap's size in pixels: the colour bitmap, or half the monochrome mask's height
/// (the mask holds AND above XOR).
fn stored_size(ii: &ICONINFO) -> Option<(u32, u32)> {
    if !ii.hbmColor.is_invalid() {
        if let Some((w, h, _)) = bitmap_size(ii.hbmColor) {
            if w > 0 && h > 0 {
                return Some((w as u32, h as u32));
            }
        }
    }
    let (w, h, _) = bitmap_size(ii.hbmMask)?;
    (w > 0 && h >= 2).then_some((w as u32, (h / 2) as u32))
}

/// Reads a shape at its stored size (the legacy exact path).
fn read_stored_shape(ii: &ICONINFO) -> Result<LoadedShape, BoxError> {
    let Some(dc) = ScreenDc::new() else {
        return Err("cursor: no screen DC".into());
    };
    let hotspot = (ii.xHotspot as i32, ii.yHotspot as i32);

    // Only a cursor with no colour bitmap at all is monochrome. A colour cursor whose bitmap is
    // 16/24-bpp (or whose GetDIBits call fails) must not fall through to `read_monochrome`: its
    // mask is the AND half only, so that path would draw half a garbage pointer.
    if ii.hbmColor.is_invalid() {
        let (width, height, pixels) =
            read_monochrome(dc.0, ii.hbmMask).ok_or("cursor: shape has no usable bitmap")?;
        return Ok(LoadedShape {
            width,
            height,
            hotspot,
            monochrome: true,
            pixels,
        });
    }

    let color = read_color(dc.0, ii.hbmColor).ok_or("cursor: colour bitmap unreadable")?;
    let (width, height, mut pixels) = (color.width, color.height, color.pixels);
    if !has_alpha(&pixels) {
        // A colour bitmap with no alpha at all is a legacy cursor: the AND mask is the
        // transparency, exactly as OBS derives it.
        match read_mask(dc.0, ii.hbmMask) {
            Some(mask) => apply_and_mask(&mut pixels, width, height, &mask),
            None => log::warn!("cursor: colour shape has neither alpha nor a usable mask"),
        }
    }
    Ok(LoadedShape {
        width,
        height,
        hotspot,
        monochrome: false,
        pixels,
    })
}

/// Renders `icon` into a `size`x`size` 32-bpp DIB with `DrawIconEx` and returns straight-alpha
/// BGRA. GDI's `AC_SRC_OVER` output is premultiplied, so it is unpremultiplied here.
fn render_colour(icon: HICON, size: u32) -> Option<Vec<u8>> {
    if size == 0 || size > 512 {
        return None;
    }
    let dc = ScreenDc::new()?;
    let mut info = BitmapInfoBuffer {
        header: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            // Negative height: top-down rows, matching `VideoFrame`.
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        colors: [RGBQUAD::default(); 256],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: `info` is a correctly sized BITMAPINFO for a 32-bpp DIB; the returned section and its
    // pixel pointer are valid until the bitmap is deleted below.
    let dib = unsafe {
        CreateDIBSection(
            Some(dc.0),
            std::ptr::from_mut(&mut info).cast::<BITMAPINFO>(),
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )
    }
    .ok()?;
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(dib.into());
        }
        return None;
    }
    // CreateDIBSection does not promise zeroed memory; a transparent start is required because GDI
    // alpha-blends the cursor over it.
    // SAFETY: the section has `size * size * 4` writable bytes.
    unsafe { std::ptr::write_bytes(bits.cast::<u8>(), 0, (size * size * 4) as usize) };
    // SAFETY: the DC and bitmaps are ours; the section is selected only for the draw.
    let mem = unsafe { CreateCompatibleDC(Some(dc.0)) };
    let drew = unsafe {
        if mem.is_invalid() {
            false
        } else {
            let old = SelectObject(mem, dib.into());
            let ok = DrawIconEx(
                mem,
                0,
                0,
                icon,
                size as i32,
                size as i32,
                0,
                None,
                DI_NORMAL,
            )
            .is_ok();
            SelectObject(mem, old);
            let _ = DeleteDC(mem);
            ok
        }
    };
    let pixels = if drew {
        // SAFETY: the section is filled by the draw and `size * size * 4` bytes are readable.
        let mut pixels =
            unsafe { std::slice::from_raw_parts(bits.cast::<u8>(), (size * size * 4) as usize) }
                .to_vec();
        unpremultiply(&mut pixels);
        Some(pixels)
    } else {
        None
    };
    // SAFETY: the section is no longer selected; deleting it releases the pixel pointer.
    unsafe {
        let _ = DeleteObject(dib.into());
    }
    pixels
}

/// GDI's alpha-blended draw writes premultiplied colour; `VideoFrame`/the compositor expect straight
/// alpha. Fully transparent pixels are cleared; opaque ones are left alone.
fn unpremultiply(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a == 0 {
            px.fill(0);
        } else if a < 255 {
            for c in px.iter_mut().take(3) {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// Copies a colour bitmap as top-down BGRA rows. GDI converts 24/16-bpp colour cursors to 32 bpp;
/// `None` means the bitmap could not be read at all.
fn read_color(hdc: HDC, hbm: HBITMAP) -> Option<ColorPixels> {
    let (width, height, _) = bitmap_size(hbm)?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let (width, height) = (width as u32, height as u32);
    let pixels = read_dib(hdc, hbm, width, height, 32)?;
    Some(ColorPixels {
        width,
        height,
        pixels,
    })
}

struct ColorPixels {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// Reads the mask bitmap at 1 bpp, top-down. The cursor's AND half is the upper half.
fn read_mask(hdc: HDC, hbm: HBITMAP) -> Option<Mask> {
    let (width, height, _) = bitmap_size(hbm)?;
    if width <= 0 || height <= 0 {
        return None;
    }
    let (width, height) = (width as u32, height as u32);
    let bits = read_dib(hdc, hbm, width, height, 1)?;
    Some(Mask {
        width,
        height,
        stride: dib_stride(width, 1),
        bits,
    })
}

/// Builds a monochrome cursor's BGRA pixels from its two mask halves.
///
/// The pixel values are chosen for the destination-inverting blend the compositor applies to a
/// cursor flagged `invert`, not for straight-alpha painting: "always white" is white with alpha 0
/// (the destination colour is preserved and the source contributes `1 - dest`, giving white),
/// "always black" is black with alpha 1, and "inverted source" is opaque white so the source
/// contributes `1 - dest`.
fn read_monochrome(hdc: HDC, hbm: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mask = read_mask(hdc, hbm)?;
    let width = mask.width;
    let height = mask.height / 2;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height, monochrome_pixels(width, height, &mask)))
}

/// The pure half of [`read_monochrome`], so the pixel encoding has a unit test.
fn monochrome_pixels(width: u32, height: u32, mask: &Mask) -> Vec<u8> {
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    for (y, row) in pixels.chunks_exact_mut(width as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let and = mask.bit(x as u32, y as u32);
            let xor = mask.bit(x as u32, y as u32 + height);
            px.copy_from_slice(&match (and, xor) {
                (true, false) => [0, 0, 0, 0],        // transparent
                (true, true) => [255, 255, 255, 255], // invert the desktop
                (false, false) => [0, 0, 0, 255],     // black
                (false, true) => [255, 255, 255, 0],  // white (see the doc comment)
            });
        }
    }
    pixels
}

/// Scales a two-half 1-bpp mask to `width` x `height` cursor pixels (mask rows = 2 * height) with
/// nearest sampling. Monochrome cursors are binary shapes, so interpolating them would only blur
/// the four pixel kinds; the target bit samples the source bit under it.
fn scale_mask(mask: &Mask, width: u32, height: u32) -> Mask {
    let rows = height * 2;
    let stride = dib_stride(width, 1);
    let mut bits = vec![0u8; stride * rows as usize];
    if width > 0 && height > 0 && mask.width > 0 && mask.height > 0 {
        for y in 0..rows {
            let sy = ((u64::from(y) * u64::from(mask.height)) / u64::from(rows)) as u32;
            for x in 0..width {
                let sx = ((u64::from(x) * u64::from(mask.width)) / u64::from(width)) as u32;
                if mask.bit(sx, sy) {
                    let p = y as usize * stride * 8 + x as usize;
                    bits[p / 8] |= 1 << (7 - p % 8);
                }
            }
        }
    }
    Mask {
        width,
        height: rows,
        stride,
        bits,
    }
}

/// Nearest-neighbour scale of straight-alpha BGRA to a square `target` (the legacy-cursor
/// fallback; very rare, so no filter).
fn scale_bgra_nearest(src: &[u8], src_w: u32, src_h: u32, target: u32) -> Vec<u8> {
    let mut out = vec![0u8; (target * target * 4) as usize];
    if src_w == 0 || src_h == 0 || target == 0 {
        return out;
    }
    for y in 0..target {
        let sy = ((u64::from(y) * u64::from(src_h)) / u64::from(target)) as usize;
        for x in 0..target {
            let sx = ((u64::from(x) * u64::from(src_w)) / u64::from(target)) as usize;
            let s = (sy * src_w as usize + sx) * 4;
            let d = ((y * target + x) * 4) as usize;
            if s + 4 <= src.len() && d + 4 <= out.len() {
                out[d..d + 4].copy_from_slice(&src[s..s + 4]);
            }
        }
    }
    out
}

/// Gives every pixel the AND mask's transparency (set = transparent, clear = opaque), leaving the
/// colour bitmap's colours alone. This is OBS' `apply_mask` without the inversion.
fn apply_and_mask(pixels: &mut [u8], width: u32, height: u32, mask: &Mask) {
    for (y, row) in pixels.chunks_exact_mut(width as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if x as u32 >= mask.width || y as u32 >= height {
                continue;
            }
            px[3] = if mask.bit(x as u32, y as u32) { 0 } else { 255 };
        }
    }
}

fn has_alpha(pixels: &[u8]) -> bool {
    pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 0)
}

/// Width/height/bit-depth of a GDI bitmap.
fn bitmap_size(hbm: HBITMAP) -> Option<(i32, i32, u16)> {
    let mut bmp = BITMAP::default();
    // SAFETY: GetObjectW writes a BITMAP into the buffer it is given when the handle is a bitmap.
    let n = unsafe {
        GetObjectW(
            hbm.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut bmp as *mut BITMAP).cast()),
        )
    };
    (n != 0).then_some((bmp.bmWidth, bmp.bmHeight, bmp.bmBitsPixel))
}

/// Bytes per row of a DIB with `bits` bits per pixel, DWORD-aligned as GetDIBits writes them.
fn dib_stride(width: u32, bits: u16) -> usize {
    (width as usize * bits as usize).div_ceil(32) * 4
}

/// Copies `hbm` into a tightly packed, top-down DIB of `bits` bits per pixel (GetDIBits requests a
/// negative height, which makes the rows top-down). `None` on any OS failure or bad size.
fn read_dib(hdc: HDC, hbm: HBITMAP, width: u32, height: u32, bits: u16) -> Option<Vec<u8>> {
    let stride = dib_stride(width, bits);
    let mut pixels = vec![0u8; stride.checked_mul(height as usize)?];
    let (w, h) = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
    // 256 palette entries so GetDIBits can write the colour table for 1-bpp masks safely into this
    // buffer (BITMAPINFO itself only has room for one).
    let mut info = BitmapInfoBuffer {
        header: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: bits,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        colors: [RGBQUAD::default(); 256],
    };
    // SAFETY: `hdc` is a live screen DC, `hbm` a live bitmap that is not selected into any DC,
    // `pixels` holds exactly `stride * height` writable bytes, and `info` is a full BITMAPINFO
    // (header plus 256 entry colour table) so GetDIBits cannot overrun it.
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            height,
            Some(pixels.as_mut_ptr().cast()),
            std::ptr::from_mut(&mut info).cast::<BITMAPINFO>(),
            DIB_RGB_COLORS,
        )
    };
    (lines == h).then_some(pixels)
}

#[repr(C)]
struct BitmapInfoBuffer {
    header: BITMAPINFOHEADER,
    colors: [RGBQUAD; 256],
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::CreateBitmap;
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon};

    fn rect(p: Placement) -> (i32, i32, u32, u32, u32, u32) {
        (p.x, p.y, p.w, p.h, p.src_x, p.src_y)
    }

    #[test]
    fn cursor_is_placed_at_screen_minus_hotspot() {
        let p = placed_rect((100, 120), (5, 7), (0, 0), (32, 32), (1920, 1080)).expect("inside");
        assert_eq!(rect(p), (95, 113, 32, 32, 0, 0));
    }

    #[test]
    fn monitor_origin_is_subtracted() {
        // A monitor left of the primary: its origin is negative, the cursor is relative to it.
        let p =
            placed_rect((-1900, 50), (4, 4), (-1920, 0), (24, 24), (1920, 1080)).expect("inside");
        assert_eq!(rect(p), (16, 46, 24, 24, 0, 0));
    }

    #[test]
    fn clipped_at_top_left_keeps_source_offset() {
        // Bitmap top-left at (-2, -2): two pixels are cut off on each axis.
        let p = placed_rect((2, 3), (4, 5), (0, 0), (32, 32), (1920, 1080)).expect("partly in");
        assert_eq!(rect(p), (0, 0, 30, 30, 2, 2));
    }

    #[test]
    fn clipped_at_bottom_right() {
        let p =
            placed_rect((1910, 1070), (0, 0), (0, 0), (32, 32), (1920, 1080)).expect("partly in");
        assert_eq!(rect(p), (1910, 1070, 10, 10, 0, 0));
    }

    #[test]
    fn cursor_off_target_is_not_drawn() {
        assert!(placed_rect((-100, 10), (0, 0), (0, 0), (32, 32), (1920, 1080)).is_none());
        assert!(placed_rect((2000, 10), (0, 0), (0, 0), (32, 32), (1920, 1080)).is_none());
        assert!(placed_rect((10, -64), (0, 0), (0, 0), (32, 32), (1920, 1080)).is_none());
        assert!(placed_rect((10, 1200), (0, 0), (0, 0), (32, 32), (1920, 1080)).is_none());
    }

    #[test]
    fn empty_shapes_are_not_drawn() {
        assert!(placed_rect((10, 10), (0, 0), (0, 0), (0, 16), (1920, 1080)).is_none());
        assert!(placed_rect((10, 10), (0, 0), (0, 0), (16, 0), (1920, 1080)).is_none());
        assert!(placed_rect((10, 10), (0, 0), (0, 0), (16, 16), (0, 0)).is_none());
    }

    #[test]
    fn hot_spot_larger_than_the_cursor_is_fine() {
        // A hotspot outside the bitmap just moves it further up/left, still relative to the screen.
        let p = placed_rect((100, 100), (40, 40), (0, 0), (32, 32), (1920, 1080)).expect("inside");
        assert_eq!(rect(p), (60, 60, 32, 32, 0, 0));
    }

    #[test]
    fn stride_matches_dib_row_padding() {
        assert_eq!(dib_stride(32, 32), 128);
        assert_eq!(dib_stride(32, 1), 4);
        assert_eq!(dib_stride(1, 1), 4);
        assert_eq!(dib_stride(33, 1), 8);
        assert_eq!(dib_stride(64, 1), 8);
        assert_eq!(dib_stride(65, 1), 12);
    }

    #[test]
    fn the_displayed_size_follows_the_monitor_dpi_and_the_pointer_size() {
        // The default base (32) at the Windows scale steps: 100, 125, 150, 175, 200 %.
        let sizes: Vec<u32> = [96, 120, 144, 168, 192]
            .into_iter()
            .map(|dpi| cursor_pixel_size(32, dpi))
            .collect();
        assert_eq!(sizes, [32, 40, 48, 56, 64]);
        // The accessibility slider's larger bases scale the same way.
        assert_eq!(cursor_pixel_size(48, 96), 48);
        assert_eq!(cursor_pixel_size(48, 144), 72);
        assert_eq!(cursor_pixel_size(64, 192), 128);
        // 15 (the slider's top) is 256 at 100 %, 512 at 200 %.
        assert_eq!(cursor_pixel_size(256, 192), 512);
        // Rounding: 32 * 110 / 96 = 36.67 -> 37.
        assert_eq!(cursor_pixel_size(32, 110), 37);
    }

    #[test]
    fn the_hotspot_scales_with_the_rendered_size() {
        // A 32-px resource drawn at 48 (150 %): 5 -> 8 (7.5 rounds up), 16 -> 24.
        assert_eq!(scale_hotspot(0, 32, 48), 0);
        assert_eq!(scale_hotspot(5, 32, 48), 8);
        assert_eq!(scale_hotspot(16, 32, 48), 24);
        // The other direction, 100 % capture of a 150 % primary: 8 -> 5 (5.33 rounds to 5).
        assert_eq!(scale_hotspot(8, 48, 32), 5);
        assert_eq!(scale_hotspot(8, 48, 64), 11);
        // Same size is identity even for a nonzero hotspot.
        assert_eq!(scale_hotspot(3, 32, 32), 3);
    }

    /// A synthetic 1-bpp mask: `rows` is one string per mask row, `#` = set (white).
    fn mask(rows: &[&str]) -> Mask {
        let width = rows.first().map_or(0, |r| r.len()) as u32;
        let height = rows.len() as u32;
        let stride = dib_stride(width, 1);
        let mut bits = vec![0u8; stride * rows.len()];
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                if c == '#' {
                    let p = y * stride * 8 + x;
                    bits[p / 8] |= 1 << (7 - p % 8);
                }
            }
        }
        Mask {
            width,
            height,
            stride,
            bits,
        }
    }

    #[test]
    fn a_synthetic_colour_cursor_is_packed_bgra_with_its_mask_as_alpha() {
        // A 2x2 colour bitmap with no alpha: the AND mask decides transparency. This is the DIB ->
        // BGRA conversion the compositor receives (BGRA, top-down).
        let mut pixels = vec![
            10, 20, 30, 0, // pixel (0,0): B,G,R,A
            40, 50, 60, 0, // pixel (1,0)
            70, 80, 90, 0, // pixel (0,1)
            100, 110, 120, 0, // pixel (1,1)
        ];
        assert!(!has_alpha(&pixels));
        let and = mask(&["#.", ".#"]);
        apply_and_mask(&mut pixels, 2, 2, &and);
        assert_eq!(pixels[3], 0); // (0,0) masked out
        assert_eq!(pixels[7], 255); // (1,0) opaque
        assert_eq!(pixels[11], 255); // (0,1) opaque
        assert_eq!(pixels[15], 0); // (1,1) masked out
                                   // The colours are untouched: straight-alpha BGRA, not premultiplied.
        assert_eq!(&pixels[0..3], &[10, 20, 30]);
        assert_eq!(&pixels[4..7], &[40, 50, 60]);
    }

    #[test]
    fn a_synthetic_monochrome_cursor_encodes_all_four_pixel_kinds() {
        // 2x2 cursor: two mask rows per half. AND above, XOR below.
        //   and: "#." / ".#"      xor: ".#" / ".#"
        // kinds: (T=transparent, W=white), (B=black, I=invert).
        let and = mask(&["#.", ".#", ".#", ".#"]);
        let pixels = monochrome_pixels(2, 2, &and);
        let px = |i: usize| -> [u8; 4] { pixels[i * 4..i * 4 + 4].try_into().unwrap() };
        // (and=1, xor=0): transparent.
        assert_eq!(px(0), [0, 0, 0, 0]);
        // (and=0, xor=1): zero-alpha white, which keeps 1 - dst = white.
        assert_eq!(px(1), [255, 255, 255, 0]);
        // (and=0, xor=0): opaque black.
        assert_eq!(px(2), [0, 0, 0, 255]);
        // (and=1, xor=1): opaque white, which inverts the destination under the invert blend.
        assert_eq!(px(3), [255, 255, 255, 255]);
        // 2x2 * 4 bytes, tightly packed.
        assert_eq!(pixels.len(), 16);
    }

    #[test]
    fn a_scaled_mask_keeps_the_two_halves_and_the_kinds() {
        // 2x2 cursor (mask 4 rows: AND above, XOR below) scaled to 4x4.
        let and = mask(&["#.", ".#", ".#", ".#"]);
        let scaled = scale_mask(&and, 4, 4);
        assert_eq!((scaled.width, scaled.height, scaled.stride), (4, 8, 4));
        // Top-left 2x2 block is the source pixel (0,0): AND=1, XOR=0 -> transparent.
        assert!(scaled.bit(0, 0));
        assert!(!scaled.bit(0, 4));
        // Source (1,0) (AND=0, XOR=1) lands at x=2,3.
        assert!(!scaled.bit(2, 0));
        assert!(scaled.bit(2, 4));
        // Source (1,1) (AND=1, XOR=1) is the invert kind at x=2,3, y=2,3.
        assert!(scaled.bit(3, 3));
        assert!(scaled.bit(3, 7));
    }

    /// A synthetic 16x16 colour cursor rendered at 48x48: exercises the real `DrawIconEx` DIB path
    /// (`GetIconInfo` on the cursor, GDI scaling, premultiplied output, unscaled alpha).
    #[test]
    fn the_dib_render_scales_a_synthetic_cursor_to_48() {
        // A solid opaque red 16x16 colour bitmap with a 1-bpp mask (all clear = opaque). Cursor
        // bitmaps are straight-alpha; GDI blends them premultiplied into the zeroed DIB, so the
        // decoded result must come back as straight red.
        let Some(dc) = ScreenDc::new() else {
            eprintln!("no screen DC; skipping GDI render test");
            return;
        };
        let mut info = BitmapInfoBuffer {
            header: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 16,
                biHeight: -16,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            colors: [RGBQUAD::default(); 256],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: the info describes a 16x16 32-bpp top-down DIB; the pointer is written below.
        let colour = unsafe {
            CreateDIBSection(
                Some(dc.0),
                std::ptr::from_mut(&mut info).cast::<BITMAPINFO>(),
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
        }
        .expect("colour DIB");
        assert!(!bits.is_null());
        for px in unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), 16 * 16 * 4) }
            .as_chunks_mut::<4>()
            .0
        {
            px.copy_from_slice(&[0, 0, 255, 255]); // premultiplied red
        }
        // SAFETY: an all-zero (opaque) 1-bpp mask; CreateIconIndirect copies both bitmaps.
        let mask = unsafe { CreateBitmap(16, 16, 1, 1, None) };
        assert!(!mask.is_invalid());
        let ii = ICONINFO {
            fIcon: false.into(),
            xHotspot: 2,
            yHotspot: 3,
            hbmMask: mask,
            hbmColor: colour,
        };
        // SAFETY: `ii` references our two bitmaps; the created cursor is destroyed below.
        let cursor = unsafe { CreateIconIndirect(&ii) }.expect("synthetic cursor");
        let shape = load_shape_at(cursor, 48).expect("rendered at 48");
        // SAFETY: the cursor and bitmaps are ours and are not used after this point.
        unsafe {
            let _ = DestroyIcon(cursor);
            let _ = DeleteObject(colour.into());
            let _ = DeleteObject(mask.into());
        }
        assert_eq!((shape.width, shape.height), (48, 48));
        assert!(!shape.monochrome);
        // 16 -> 48 is 3x, so the (2,3) hotspot is (6,9) in the rendered image.
        assert_eq!(shape.hotspot, (6, 9));
        // Solid red, opaque, and unpremultiplied: R=255, G=B=0.
        let px = &shape.pixels[(24 * 48 + 24) * 4..][..4];
        assert_eq!(px, [0, 0, 255, 255], "{px:?}");
        assert!(has_alpha(&shape.pixels));
        // Every pixel should be covered (the synthetic bitmap is fully opaque).
        assert!(shape.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn no_second_read_for_the_same_handle_and_size() {
        // The cache key is (HCURSOR, displayed pixel size): a moving cursor keeps the key, so its
        // shape is not re-read; a DPI / pointer-size change or a new shape breaks it exactly once.
        let shape = Shape {
            handle: 0x1234,
            pixels: 48,
        };
        assert!(!shape_is_stale(shape, 0x1234, 48));
        // Same handle, different rendered size (display scaling changed): re-read.
        assert!(shape_is_stale(shape, 0x1234, 64));
        // Different handle, same size (cursor shape changed): re-read.
        assert!(shape_is_stale(shape, 0x5678, 48));
        // A fresh source has no shape yet, so the first tick always reads.
        assert!(shape_is_stale(Shape::default(), 0x1234, 48));
    }
}
