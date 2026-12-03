//! The mouse cursor for DXGI Desktop Duplication capture.
//!
//! Derived from OBS Studio's `plugins/win-capture/cursor-capture.c`
//! (<https://github.com/obsproject/obs-studio>), Copyright (C) the OBS authors,
//! licensed GPL-2.0-or-later. Ferrous Studio is GPL-3.0; the "or later" clause makes the two
//! compatible. See `THIRD-PARTY-NOTICES.md`.
//!
//! Desktop Duplication hands over the composed desktop *without* the pointer (the pointer is a
//! separate, hardware-composited plane), so a display capture has to draw it itself. This is a
//! port of OBS' `cursor-capture.c`:
//!
//! - [`CursorCapture::update`] asks Windows for the cursor position every tick, but only reads the
//!   shape (`GetIconInfo` + bitmaps) when the cursor handle changes. Animated cursors change handle
//!   per frame, so they keep working.
//! - A 32-bpp colour cursor is uploaded as straight-alpha BGRA. Some legacy cursors have a 32-bpp
//!   colour bitmap with no alpha at all: their transparency comes from the AND mask, so that mask
//!   supplies the alpha instead.
//! - A monochrome cursor is a 1-bpp mask two cursor-heights tall: the AND mask above the XOR mask.
//!   Its four pixel kinds (transparent, black, white, invert-the-desktop) are encoded in a tiny BGRA
//!   texture and drawn with a blend that inverts the destination for the "invert" kind
//!   (`INV_DEST_COLOR`), matching the hardware cursor.
//!
//! Coordinates are physical pixels: the capture process is per-monitor DPI aware and nothing here
//! scales anything. Drawing allocates nothing; the texture is only rewritten when the shape changes
//! and is only recreated when the shape's size changes.
//!
//! Known limitation: the bitmap is drawn 1:1, so Windows' cursor-size setting and per-monitor DPI
//! scaling are not applied. The hotspot still aligns; only the pointer can look the wrong size on a
//! scaled or mixed-DPI desktop.

use std::ffi::c_void;
use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::core::{s, PCSTR};
use windows::Win32::Foundation::TRUE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, RGBQUAD,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, HCURSOR, ICONINFO,
};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

const SHADER: &str = r#"
Texture2D<float4> cursor : register(t0);
cbuffer Params : register(b0) {
    float4 rect;       // left, top, right, bottom, in target pixels
    float2 target;     // target size in pixels
    float2 src_offset; // top-left of the visible part, in cursor pixels
};

float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 t = float2(id & 1, (id >> 1) & 1);
    float2 p = float2(lerp(rect.x, rect.z, t.x), lerp(rect.y, rect.w, t.y));
    return float4(p.x / target.x * 2.0 - 1.0, 1.0 - p.y / target.y * 2.0, 0.0, 1.0);
}

float4 ps(float4 pos : SV_Position) : SV_Target {
    // The cursor is copied 1:1, so read the exact texel for this target pixel. Clipping has
    // already been folded into src_offset.
    return cursor.Load(int3(int2(pos.xy) + int2(src_offset), 0));
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    /// Left, top, right, bottom of the visible quad, in target pixels.
    rect: [f32; 4],
    /// Width and height of the target.
    target: [f32; 2],
    /// Top-left of the visible part, in cursor pixels.
    src_offset: [f32; 2],
}

/// The visible part of a cursor shape after clipping it to the capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// The cursor bitmap on the GPU. `srv` keeps the texture alive.
struct CursorTexture {
    width: u32,
    height: u32,
    tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
}

/// What was last read from the OS. `handle` is compared on every tick; `ok` is false when the
/// shape could not be read, so a stale texture is never drawn.
#[derive(Clone, Copy, Default)]
struct Shape {
    handle: isize,
    hotspot: (i32, i32),
    monochrome: bool,
    ok: bool,
}

/// Draws the Windows cursor into a DXGI desktop-duplication frame.
pub struct CursorCapture {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuf: ID3D11Buffer,
    /// Straight-alpha blend for colour cursors.
    blend: ID3D11BlendState,
    /// Destination-inverting blend for monochrome cursors.
    invert_blend: ID3D11BlendState,
    texture: Option<CursorTexture>,
    shape: Shape,
    visible: bool,
    screen: (i32, i32),
    /// A shape that failed to load, and when to retry it. Without this a transient GDI failure would
    /// hide the cursor for as long as that handle lives.
    failed_handle: isize,
    next_retry: Instant,
    last_warn: Instant,
}

impl CursorCapture {
    /// Compiles the draw pipeline. Fails only on real device/shader errors (a missing cursor shape
    /// is not an error: there simply is nothing to draw until one appears).
    pub fn new(device: &ID3D11Device) -> Result<Self, BoxError> {
        let vsb = compile_shader(s!("vs"), s!("vs_5_0"))?;
        let psb = compile_shader(s!("ps"), s!("ps_5_0"))?;
        let mut vs = None;
        let mut ps = None;
        let mut cbuf = None;
        let mut blend = None;
        let mut invert_blend = None;
        let (color_desc, invert_desc) = (blend_desc(false), blend_desc(true));
        // SAFETY: creating this object's pipeline from compiled bytecode and plain descriptions;
        // every output is an independently owned COM reference.
        unsafe {
            device.CreateVertexShader(blob_bytes(&vsb), None, Some(&mut vs))?;
            device.CreatePixelShader(blob_bytes(&psb), None, Some(&mut ps))?;
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&desc, None, Some(&mut cbuf))?;
            device.CreateBlendState(&color_desc, Some(&mut blend))?;
            device.CreateBlendState(&invert_desc, Some(&mut invert_blend))?;
        }
        Ok(Self {
            vs: vs.ok_or("cursor: no vertex shader")?,
            ps: ps.ok_or("cursor: no pixel shader")?,
            cbuf: cbuf.ok_or("cursor: no constant buffer")?,
            blend: blend.ok_or("cursor: no blend state")?,
            invert_blend: invert_blend.ok_or("cursor: no invert blend state")?,
            texture: None,
            shape: Shape::default(),
            visible: false,
            screen: (0, 0),
            failed_handle: 0,
            next_retry: Instant::now(),
            last_warn: Instant::now(),
        })
    }

    /// Reads the current OS cursor. Returns true when a cursor is visible and its cached texture is
    /// ready. The shape is refreshed and re-uploaded only when the cursor handle changes.
    pub fn update(&mut self, device: &ID3D11Device) -> bool {
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `ci` is a correctly sized CURSORINFO; GetCursorInfo only writes into it.
        if let Err(e) = unsafe { GetCursorInfo(&mut ci) } {
            self.warn_once(&format!("GetCursorInfo failed: {e}"));
            self.visible = false;
            return false;
        }
        self.screen = (ci.ptScreenPos.x, ci.ptScreenPos.y);

        let showing = ci.flags.0 & CURSOR_SHOWING.0 != 0;
        let handle = ci.hCursor.0 as isize;
        if showing && !ci.hCursor.is_invalid() && handle != self.shape.handle {
            // A failed load is retried after a short backoff, but the last good shape stays on
            // screen in the meantime (hiding the pointer on one transient GDI failure is worse).
            let waiting = handle == self.failed_handle && Instant::now() < self.next_retry;
            if !waiting {
                match load_shape(ci.hCursor) {
                    Ok(shape) => match self.set_shape(device, &shape) {
                        Ok(()) => {
                            self.shape = Shape {
                                handle,
                                hotspot: shape.hotspot,
                                monochrome: shape.monochrome,
                                ok: true,
                            };
                            self.failed_handle = 0;
                        }
                        Err(e) => self.fail_shape(handle, &format!("uploading: {e}")),
                    },
                    Err(e) => self.fail_shape(handle, &format!("reading: {e}")),
                }
            }
        }

        self.visible = showing && self.shape.ok && self.texture.is_some();
        self.visible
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

    /// Draws the cached cursor into `rtv` (a BGRA8 target of `width`x`height`). `origin` is the
    /// screen coordinate of the target's top-left, so the cursor is placed at
    /// `screen_pos - hotspot - origin`. Clipped at the target's edges; a no-op if not visible.
    ///
    /// The caller's pipeline state is not preserved (the target, shaders and blend state are reset
    /// afterwards), so bind whatever the next pass needs.
    pub fn draw(
        &mut self,
        ctx: &ID3D11DeviceContext,
        rtv: &ID3D11RenderTargetView,
        width: u32,
        height: u32,
        origin: (i32, i32),
    ) {
        if !self.visible {
            return;
        }
        let Some(texture) = self.texture.as_ref() else {
            return;
        };
        let Some(place) = placed_rect(
            self.screen,
            self.shape.hotspot,
            origin,
            (texture.width, texture.height),
            (width, height),
        ) else {
            return;
        };
        let params = Params {
            rect: [
                place.x as f32,
                place.y as f32,
                (place.x + place.w as i32) as f32,
                (place.y + place.h as i32) as f32,
            ],
            target: [width as f32, height as f32],
            src_offset: [place.src_x as f32, place.src_y as f32],
        };
        let blend = if self.shape.monochrome {
            &self.invert_blend
        } else {
            &self.blend
        };
        // SAFETY: all objects are this compositor's own, live past the call, and the constant
        // buffer is updated with exactly its size. The target is a CPU-side BGRA8 view supplied by
        // the caller and stays valid for the draw. Everything is unbound again at the end.
        unsafe {
            ctx.UpdateSubresource(
                &self.cbuf,
                0,
                None,
                &params as *const Params as *const c_void,
                0,
                0,
            );
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(texture.srv.clone())]));
            ctx.OMSetBlendState(blend, None, u32::MAX);
            ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.Draw(4, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
            ctx.OMSetBlendState(None, None, u32::MAX);
        }
    }

    /// Uploads a shape, reusing the texture when the size is unchanged.
    fn set_shape(&mut self, device: &ID3D11Device, shape: &LoadedShape) -> Result<(), BoxError> {
        if let Some(tex) = self.texture.as_ref() {
            if (tex.width, tex.height) == (shape.width, shape.height) {
                // SAFETY: `pixels` is a tightly packed `width * height * 4` BGRA buffer and `tex`
                // is a default-usage texture of exactly that size. The immediate context applies
                // the copy in command-stream order (the capture thread is the only writer).
                unsafe {
                    let ctx = device.GetImmediateContext()?;
                    ctx.UpdateSubresource(
                        &tex.tex,
                        0,
                        None,
                        shape.pixels.as_ptr().cast(),
                        shape.width * 4,
                        0,
                    );
                }
                return Ok(());
            }
        }
        self.texture = Some(upload(device, shape)?);
        Ok(())
    }
}

/// A shape read from the OS, ready to upload: tightly packed BGRA rows.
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

/// A screen DC, released on drop. Only needs to exist while GetDIBits copies a bitmap.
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

/// Reads a cursor shape from `icon`. The caller owns `icon` (the OS cursor handle is not ours to
/// destroy, so it is used directly: `GetIconInfo` does not modify or take it).
fn load_shape(icon: HCURSOR) -> Result<LoadedShape, BoxError> {
    let mut ii = ICONINFO::default();
    // SAFETY: GetIconInfo fills `ii`, whose bitmaps are then owned by us and released by
    // `IconBitmaps`; `icon` stays valid for the call (it is the current system cursor).
    unsafe { GetIconInfo(icon.into(), &mut ii)? };
    let ii = IconBitmaps(ii);
    let ii = &ii.0;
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
            Some(mask) => apply_and_mask(&mut pixels, width, &mask),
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

/// Builds a monochrome cursor's RGBA pixels from its two mask halves.
///
/// The pixel values are chosen for the destination-inverting blend handed to D3D11, not for
/// straight-alpha painting: "always white" is white with alpha 0 (the destination colour is
/// preserved and the source contributes `1 - dest`, giving white), "always black" is black with
/// alpha 1, and "inverted source" is opaque white so the source contributes `1 - dest`.
fn read_monochrome(hdc: HDC, hbm: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mask = read_mask(hdc, hbm)?;
    let width = mask.width;
    let height = mask.height / 2;
    if width == 0 || height == 0 {
        return None;
    }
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
    Some((width, height, pixels))
}

/// Gives every pixel the AND mask's transparency (set = transparent, clear = opaque), leaving the
/// colour bitmap's colours alone. This is OBS' `apply_mask` without the inversion.
fn apply_and_mask(pixels: &mut [u8], width: u32, mask: &Mask) {
    for (y, row) in pixels.chunks_exact_mut(width as usize * 4).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if x as u32 >= mask.width {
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

/// Uploads a shape to a BGRA8 texture the shader can `Load` from. Recreated only when the shape's
/// size changes; `set_shape` updates an existing same-size texture instead.
fn upload(device: &ID3D11Device, shape: &LoadedShape) -> Result<CursorTexture, BoxError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: shape.width,
        Height: shape.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: shape.pixels.as_ptr().cast(),
        SysMemPitch: shape.width * 4,
        SysMemSlicePitch: 0,
    };
    let mut tex = None;
    // SAFETY: the shape's pixels are `width * height * 4` bytes with the pitch given, and both
    // created objects are returned as owned COM references.
    unsafe {
        device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
        let tex = tex.ok_or("cursor: no texture")?;
        let mut srv = None;
        device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
        Ok(CursorTexture {
            width: shape.width,
            height: shape.height,
            tex,
            srv: srv.ok_or("cursor: no texture view")?,
        })
    }
}

fn blend_desc(invert: bool) -> D3D11_BLEND_DESC {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: TRUE,
        // Colour cursors are straight alpha. Monochrome pixels use the destination colour as the
        // source factor, which turns opaque white into an inversion of the framebuffer.
        SrcBlend: if invert {
            D3D11_BLEND_INV_DEST_COLOR
        } else {
            D3D11_BLEND_SRC_ALPHA
        },
        DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D11_BLEND_OP_ADD,
        SrcBlendAlpha: D3D11_BLEND_ONE,
        DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
        BlendOpAlpha: D3D11_BLEND_OP_ADD,
        RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
    };
    desc
}

fn compile_shader(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob, BoxError> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: the source buffer outlives the call; the returned blobs are owned.
    let r = unsafe {
        D3DCompile(
            SHADER.as_ptr() as *const c_void,
            SHADER.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = r {
        let msg = errors
            .map(|b: ID3DBlob| {
                // SAFETY: the error blob owns this memory for its lifetime.
                unsafe {
                    String::from_utf8_lossy(std::slice::from_raw_parts(
                        b.GetBufferPointer() as *const u8,
                        b.GetBufferSize(),
                    ))
                    .into_owned()
                }
            })
            .unwrap_or_default();
        return Err(format!("cursor shader didn't compile: {e} {msg}").into());
    }
    code.ok_or_else(|| "cursor shader: no code".into())
}

fn blob_bytes(b: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns this memory for its lifetime.
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
