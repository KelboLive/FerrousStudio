//! HDR capture: when a display runs in HDR, Windows' 8-bit capture clips everything brighter than SDR
//! white, so bright skies, lights and white walls in an HDR game come out as flat white. Instead we
//! capture 16-bit floating point (scRGB) and tone-map it on the GPU to an ordinary 8-bit picture:
//! up to Windows' "SDR content brightness" everything is unchanged, and brighter detail rolls off
//! smoothly instead of clipping. This is what OBS does when it records SDR from an HDR display.

use std::ffi::c_void;

use windows::core::{s, PCSTR};
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
    DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION, DXGI_MODE_ROTATION_ROTATE180,
    DXGI_MODE_ROTATION_ROTATE270, DXGI_MODE_ROTATION_ROTATE90, DXGI_SAMPLE_DESC,
};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Whether any active display is in HDR, and its SDR white level in nits (Windows' "SDR content
/// brightness"). `None` when no display is in HDR (capture stays 8-bit).
pub fn hdr_display() -> Option<f32> {
    let r = query_hdr(None);
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| match r {
        Some(n) => log::info!(
            "display is in HDR (SDR content brightness {n:.0} nits): captures will be tone-mapped"
        ),
        None => log::info!("no display is in HDR: captures are standard range"),
    });
    r
}

/// HDR state of one monitor, matched by its GDI device name (for example `\\.\DISPLAY1`). Unlike
/// [`hdr_display`] this does not let one HDR display decide the format for an SDR one.
pub fn hdr_display_for(device_name: &str) -> Option<f32> {
    let r = query_hdr(Some(device_name));
    log::info!(
        "monitor {device_name}: {}",
        match r {
            Some(n) => format!("HDR (SDR white {n:.0} nits)"),
            None => "standard range".into(),
        }
    );
    r
}

/// [`hdr_display_for`] without a line in the log, for looking again and again.
pub(crate) fn hdr_white_of(device_name: &str) -> Option<f32> {
    query_hdr(Some(device_name))
}

fn query_hdr(only_device: Option<&str>) -> Option<f32> {
    // SAFETY: plain Win32 queries into buffers sized by the API itself.
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm)
            .ok()
            .ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
        .ok()
        .ok()?;
        paths.truncate(np as usize);
        for p in &paths {
            if let Some(want) = only_device {
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: p.sourceInfo.adapterId,
                        id: p.sourceInfo.id,
                    },
                    ..Default::default()
                };
                if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                    continue;
                }
                let name = String::from_utf16_lossy(&source.viewGdiDeviceName);
                if !name.trim_end_matches('\0').eq_ignore_ascii_case(want) {
                    continue;
                }
            }
            let header = |kind, size: usize| DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: kind,
                size: size as u32,
                adapterId: p.targetInfo.adapterId,
                id: p.targetInfo.id,
            };
            let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
                header: header(
                    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                    std::mem::size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(),
                ),
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut color.header) != 0 {
                continue;
            }
            // Bit 1: advanced colour (HDR) enabled.
            if color.Anonymous.value & 0b10 == 0 {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: header(
                    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    std::mem::size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(),
                ),
                SDRWhiteLevel: 0,
            };
            let nits =
                if DisplayConfigGetDeviceInfo(&mut white.header) == 0 && white.SDRWhiteLevel > 0 {
                    white.SDRWhiteLevel as f32 / 1000.0 * 80.0
                } else {
                    203.0
                };
            return Some(nits.clamp(80.0, 1000.0));
        }
        None
    }
}

/// The active display outputs as Windows' display configuration describes them: the monitor's own
/// device-interface path, the adapter LUID + target id of the output ("which port") and the GDI
/// device name. This is the stable identity a saved display source stores (design
/// `docs/archive/DESIGN-STABLE-SOURCE-IDS.md` §2.1); it reuses the same `QueryDisplayConfig` walk as the
/// HDR probe above instead of opening a second one.
///
/// `monitorDevicePath` can be empty for virtual/RDP/indirect displays; the LUID + target id and
/// the GDI name are then all the identity there is.
pub(crate) fn display_targets() -> Vec<crate::DisplayTarget> {
    let mut out = Vec::new();
    // SAFETY: plain Win32 queries into buffers sized by the API itself; every buffer is owned here
    // and outlives the calls that fill it.
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm)
            .ok()
            .is_err()
        {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut np,
            paths.as_mut_ptr(),
            &mut nm,
            modes.as_mut_ptr(),
            None,
        )
        .ok()
        .is_err()
        {
            return out;
        }
        paths.truncate(np as usize);
        for p in &paths {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: p.sourceInfo.adapterId,
                    id: p.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 {
                continue;
            }
            let device_name = utf16_fixed(&source.viewGdiDeviceName);
            if device_name.is_empty() {
                continue;
            }
            let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                    size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                    adapterId: p.targetInfo.adapterId,
                    id: p.targetInfo.id,
                },
                ..Default::default()
            };
            // A virtual/indirect display may refuse the target name: the path stays `None` and the
            // port tier answers instead.
            let path = (DisplayConfigGetDeviceInfo(&mut target.header) == 0)
                .then(|| utf16_fixed(&target.monitorDevicePath))
                .filter(|p| !p.is_empty());
            out.push(crate::DisplayTarget {
                device_name,
                path,
                adapter_luid: Some(luid_i64(p.targetInfo.adapterId)),
                target_id: Some(p.targetInfo.id),
            });
        }
    }
    out
}

/// The NUL-terminated string inside a fixed UTF-16 array.
fn utf16_fixed(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn luid_i64(luid: windows::Win32::Foundation::LUID) -> i64 {
    (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart)
}

const SHADER: &str = r#"
Texture2D<float4> src : register(t0);
cbuffer Params : register(b0) { float scale; float knee; uint turn; uint tone; };
float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
// Which source texel an output pixel shows for each turn.
int3 at(float2 pos) {
    int2 p = int2(pos), size;
    src.GetDimensions(size.x, size.y);
    if (turn == 1) return int3(p.y, size.y - 1 - p.x, 0);
    if (turn == 2) return int3(size.x - 1 - p.x, size.y - 1 - p.y, 0);
    if (turn == 3) return int3(size.x - 1 - p.y, p.x, 0);
    return int3(p, 0);
}
float4 ps(float4 pos : SV_Position) : SV_Target {
    if (tone == 0) return float4(src.Load(at(pos.xy)).rgb, 1);
    // scRGB: linear, 1.0 = 80 nits. Scale so SDR white is 1.0; out-of-gamut (negative) parts clip.
    float3 c = max(src.Load(at(pos.xy)).rgb * scale, 0);
    // Roll off highlights on the brightest channel (keeps hue): identity below the knee, and
    // [knee, infinity) squeezed into [knee, 1).
    float m = max(c.r, max(c.g, c.b));
    if (m > knee) {
        float t = (m - knee) / (1 - knee);
        float nm = knee + (1 - knee) * (1 - exp(-t));
        c *= nm / m;
    }
    c = saturate(c);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(c, 1.0 / 2.4) - 0.055;
    return float4(lerp(hi, lo, step(c, 0.0031308)), 1);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    scale: f32,
    knee: f32,
    turn: u32,
    tone: u32,
}

/// How far a picture is turned clockwise to show a monitor that stands on its side the right way up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Turn {
    #[default]
    None,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Turn {
    /// Turn for a display rotation.
    pub fn of(rotation: DXGI_MODE_ROTATION) -> Self {
        match rotation {
            DXGI_MODE_ROTATION_ROTATE90 => Self::Quarter,
            DXGI_MODE_ROTATION_ROTATE180 => Self::Half,
            DXGI_MODE_ROTATION_ROTATE270 => Self::ThreeQuarters,
            _ => Self::None,
        }
    }

    /// The size of a `w` by `h` picture once it is turned.
    pub fn size(self, w: u32, h: u32) -> (u32, u32) {
        match self {
            Self::None | Self::Half => (w, h),
            Self::Quarter | Self::ThreeQuarters => (h, w),
        }
    }
}

/// Tone-maps captured scRGB frames into an 8-bit BGRA texture on the capture's own device.
pub struct ToneMapper {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cbuf: ID3D11Buffer,
    out: Option<(u32, u32, ID3D11Texture2D, ID3D11RenderTargetView)>,
    staging: Option<(u32, u32, ID3D11Texture2D)>,
    /// The source texture last seen and its view (WGC reuses a small texture pool), keyed by
    /// pointer and size: a recycled pointer for a differently-sized texture must not reuse it.
    srv: Option<(*mut c_void, u32, u32, ID3D11ShaderResourceView)>,
    /// SDR white in nits; `None` for a picture that is not HDR and only needs turning.
    white_nits: Option<f32>,
    turn: Turn,
}

// SAFETY: D3D11 objects are free-threaded; the mapper is only used on the capture thread.
unsafe impl Send for ToneMapper {}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob, BoxError> {
    let mut code = None;
    let mut errors = None;
    // SAFETY: the source buffer outlives the call; the blobs are returned owned.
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
            .map(|b: ID3DBlob| unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    b.GetBufferPointer() as *const u8,
                    b.GetBufferSize(),
                ))
                .into_owned()
            })
            .unwrap_or_default();
        return Err(format!("HDR shader didn't compile: {e} {msg}").into());
    }
    code.ok_or_else(|| "HDR shader: no code".into())
}

fn bytes(b: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns this memory for its lifetime.
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

impl ToneMapper {
    /// Creates a tone mapper for `device` with the given peak white level.
    pub fn new(device: &ID3D11Device, white_nits: f32) -> Result<Self, BoxError> {
        Self::with_turn(device, Some(white_nits), Turn::None)
    }

    /// Tone-maps when `white_nits` is given, and turns the picture as well.
    pub fn with_turn(
        device: &ID3D11Device,
        white_nits: Option<f32>,
        turn: Turn,
    ) -> Result<Self, BoxError> {
        let vsb = compile(s!("vs"), s!("vs_5_0"))?;
        let psb = compile(s!("ps"), s!("ps_5_0"))?;
        let (mut vs, mut ps, mut cbuf) = (None, None, None);
        // SAFETY: creating objects from compiled bytecode and a constant-buffer description.
        unsafe {
            device.CreateVertexShader(bytes(&vsb), None, Some(&mut vs))?;
            device.CreatePixelShader(bytes(&psb), None, Some(&mut ps))?;
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&desc, None, Some(&mut cbuf))?;
        }
        if let Some(nits) = white_nits {
            log::info!("HDR display: tone-mapping captures to SDR (SDR white {nits:.0} nits)");
        }
        Ok(Self {
            vs: vs.ok_or("no vertex shader")?,
            ps: ps.ok_or("no pixel shader")?,
            cbuf: cbuf.ok_or("no constant buffer")?,
            out: None,
            staging: None,
            srv: None,
            white_nits,
            turn,
        })
    }

    /// Tone-maps `src` (scRGB, R16G16B16A16_FLOAT) into the mapper's BGRA texture and returns it.
    pub fn run(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src: &ID3D11Texture2D,
        w: u32,
        h: u32,
    ) -> Result<ID3D11Texture2D, BoxError> {
        if self
            .out
            .as_ref()
            .is_none_or(|(ow, oh, ..)| (*ow, *oh) != (w, h))
        {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let (mut tex, mut rtv) = (None, None);
            // SAFETY: plain resource creation on the capture device.
            unsafe {
                device.CreateTexture2D(&desc, None, Some(&mut tex))?;
                let tex = tex.as_ref().ok_or("no HDR target")?;
                device.CreateRenderTargetView(tex, None, Some(&mut rtv))?;
            }
            self.out = Some((w, h, tex.ok_or("no HDR target")?, rtv.ok_or("no HDR view")?));
        }
        let (_, _, out, rtv) = self.out.as_ref().expect("made above");
        let (out, rtv) = (out.clone(), rtv.clone());
        self.run_into(device, ctx, src, w, h, &rtv)?;
        Ok(out)
    }

    /// Tone-maps and turns `src` into `dst` (`w` by `h`, the turned size) with the same shader as `run`.
    ///
    /// Unlike [`run`](Self::run) this performs no copy to an owned texture, so the caller must
    /// signal its fence (and wait on it) after this returns: the draw is not followed by a copy.
    pub fn run_into(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        src: &ID3D11Texture2D,
        w: u32,
        h: u32,
        dst: &ID3D11RenderTargetView,
    ) -> Result<(), BoxError> {
        let params = Params {
            scale: 80.0 / self.white_nits.unwrap_or(80.0),
            knee: 0.75,
            turn: self.turn as u32,
            tone: u32::from(self.white_nits.is_some()),
        };
        // SAFETY: binds this mapper's own objects and a view of the captured texture for one draw,
        // then unbinds them so the capture's texture isn't held.
        unsafe {
            let key = windows::core::Interface::as_raw(src);
            let srv = match &self.srv {
                Some((k, kw, kh, v)) if *k == key && *kw == w && *kh == h => v.clone(),
                _ => {
                    let mut srv = None;
                    device.CreateShaderResourceView(src, None, Some(&mut srv))?;
                    let srv = srv.ok_or("no HDR source view")?;
                    self.srv = Some((key, w, h, srv.clone()));
                    srv
                }
            };
            ctx.UpdateSubresource(
                &self.cbuf,
                0,
                None,
                &params as *const Params as *const c_void,
                0,
                0,
            );
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.IASetInputLayout(None);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            ctx.OMSetRenderTargets(Some(&[Some(dst.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            ctx.Draw(3, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
            ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    /// Copies the last tone-mapped picture to the CPU: calls `row(y, bytes)` for every row (BGRA).
    pub fn read(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        row: impl FnMut(usize, &[u8]),
    ) -> Result<(), BoxError> {
        let Some((w, h, out, _)) = self.out.as_ref() else {
            return Ok(());
        };
        let (w, h, out) = (*w, *h, out.clone());
        self.read_texture(device, ctx, &out, w, h, row)
    }

    /// Copies `tex` (BGRA8) to a reusable staging texture and calls `row(y, bytes)` for every row.
    pub fn read_texture(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        tex: &ID3D11Texture2D,
        w: u32,
        h: u32,
        mut row: impl FnMut(usize, &[u8]),
    ) -> Result<(), BoxError> {
        if self
            .staging
            .as_ref()
            .is_none_or(|(sw, sh, _)| (*sw, *sh) != (w, h))
        {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging_tex = None;
            // SAFETY: plain resource creation.
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging_tex))? };
            self.staging = Some((w, h, staging_tex.ok_or("no staging texture")?));
        }
        let (_, _, staging) = self.staging.as_ref().expect("made above");
        // SAFETY: the staging texture is mapped for reading and unmapped before returning; rows are
        // read within the mapped pitch.
        unsafe {
            ctx.CopyResource(staging, tex);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let base = m.pData as *const u8;
            let pitch = m.RowPitch as usize;
            for y in 0..h as usize {
                row(
                    y,
                    std::slice::from_raw_parts(base.add(y * pitch), w as usize * 4),
                );
            }
            ctx.Unmap(staging, 0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;

    /// Turns a 3x2 picture with the real shader on Windows' software renderer, which every machine
    /// has, and reads it back.
    fn turned(turn: Turn) -> Option<Vec<u8>> {
        let (mut device, mut context) = (None, None);
        // SAFETY: plain device creation with valid out-parameters.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .ok()?;
        }
        let (device, context): (ID3D11Device, ID3D11DeviceContext) = (device?, context?);
        let texture = |w: u32, h: u32, data: Option<&[u8]>| {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let init = data.map(|d| D3D11_SUBRESOURCE_DATA {
                pSysMem: d.as_ptr() as *const c_void,
                SysMemPitch: w * 4,
                SysMemSlicePitch: 0,
            });
            let mut t: Option<ID3D11Texture2D> = None;
            // SAFETY: the description and the initial rows are valid for the call.
            unsafe {
                device
                    .CreateTexture2D(&desc, init.as_ref().map(|i| i as *const _), Some(&mut t))
                    .unwrap()
            };
            t.unwrap()
        };
        // 1 2 3
        // 4 5 6
        let pixels: Vec<u8> = (1..=6u8)
            .flat_map(|v| [v * 10, v * 20, v * 30, 255])
            .collect();
        let src = texture(3, 2, Some(&pixels));
        let (w, h) = turn.size(3, 2);
        let dst = texture(w, h, None);
        let mut rtv = None;
        // SAFETY: `dst` is a render target on this device.
        unsafe {
            device
                .CreateRenderTargetView(&dst, None, Some(&mut rtv))
                .unwrap()
        };
        let mut m = ToneMapper::with_turn(&device, None, turn).unwrap();
        m.run_into(&device, &context, &src, w, h, &rtv.unwrap())
            .unwrap();
        let mut out = Vec::new();
        m.read_texture(&device, &context, &dst, w, h, |_, row| {
            out.extend(row.chunks(4).map(|p| {
                assert_eq!((p[1], p[2]), (p[0] * 2, p[0] * 3), "colours changed");
                p[0] / 10
            }))
        })
        .unwrap();
        Some(out)
    }

    #[test]
    fn a_monitor_on_its_side_is_shown_the_right_way_up() {
        let Some(same) = turned(Turn::None) else {
            eprintln!("no software renderer here; skipping");
            return;
        };
        assert_eq!(same, [1, 2, 3, 4, 5, 6]);
        assert_eq!(turned(Turn::Quarter).unwrap(), [4, 1, 5, 2, 6, 3]);
        assert_eq!(turned(Turn::Half).unwrap(), [6, 5, 4, 3, 2, 1]);
        assert_eq!(turned(Turn::ThreeQuarters).unwrap(), [3, 6, 2, 5, 1, 4]);
    }
}
