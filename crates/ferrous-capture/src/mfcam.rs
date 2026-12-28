//! Webcams read in this process through Media Foundation, as NV12.
//!
//! The FFmpeg route (DirectShow, converted to BGRA, 8 MB a frame down a pipe at 1080p) costs a helper process,
//! a CPU colour conversion and a pipe. Here the device's own format (YUY2, NV12 or Motion JPEG) is turned into
//! NV12 by Media Foundation's source reader (the GPU video engine decodes Motion JPEG where the driver has one),
//! and the GPU compositor converts that to colour only where it is drawn, like a Ferrous Link picture.
//!
//! With GPU capture on, the reader keeps the picture on a D3D11 device (a DXGI surface buffer), the same
//! video processor conversion the media source uses turns it into BGRA in a shared ring slot
//! ([`crate::gpu_convert`]), and the source publishes a shared frame like the media source: nothing crosses
//! PCIe and the CPU only issues the GPU work. Drivers that refuse the device manager, and pictures whose colour
//! attributes say HDR/non-BT.709, keep the proven CPU NV12 path. A software sample or a failed conversion is
//! read back to CPU NV12 too, so the camera never fails because the GPU path is unavailable.
//!
//! Used for every device with no audio of its own unless `FERROUS_FFMPEG_CAMERA` is set; if it can't start
//! (device not found, no usable format), the FFmpeg route takes over.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use ferrous_core::VideoFrame;
use parking_lot::Mutex;
use windows::core::{Interface, GUID};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

use crate::gpu_convert::{publish_gpu_sample, sdr_709_ok, GpuOut, GpuPublish, HeldQueue};
use crate::{CameraInfo, Source};

/// How long a CPU picture stays wanted after [`Source::latest_frame`] is called. A consumer polled once a
/// second still keeps the CPU copy warm; a purely GPU consumer never asks, so only the priming picture is
/// made.
const CPU_GRACE_MS: u64 = 2000;

/// Everything the capture thread and the source share: the newest CPU NV12 picture, the newest shared
/// GPU one, whether the GPU path is healthy, and when CPU pixels were last wanted.
#[derive(Clone)]
struct Shared {
    latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    size: Arc<Mutex<(u32, u32)>>,
    /// The newest picture as a shared GPU texture (GPU path only).
    latest_gpu: Arc<Mutex<Option<VideoFrame>>>,
    /// The GPU path is enabled and has not failed.
    gpu: Arc<AtomicBool>,
    /// When a CPU frame was last asked for, in ms since `epoch`. With the GPU path on, the CPU copy
    /// only runs while somebody needs it (a filter or consumer the GPU path can't serve).
    cpu_wanted: Arc<AtomicU64>,
    /// Pictures published so far, on either path (see [`Source::frame_serial`]).
    serial: Arc<AtomicU64>,
    epoch: Instant,
}

impl Shared {
    fn new() -> Self {
        Self {
            latest: Arc::default(),
            size: Arc::default(),
            latest_gpu: Arc::default(),
            gpu: Arc::new(AtomicBool::new(false)),
            cpu_wanted: Arc::default(),
            serial: Arc::default(),
            epoch: Instant::now(),
        }
    }

    /// GPU capture is wanted (the compositor takes shared textures) and hasn't failed for this source.
    /// The global switch is read live: the engine may set it after the source was created.
    fn gpu_on(&self) -> bool {
        crate::gpu_capture() && self.gpu.load(Ordering::Relaxed)
    }

    /// A picture was just published: a scene resting on this camera draws again.
    fn published(&self) {
        self.serial.fetch_add(1, Ordering::Relaxed);
    }

    /// A consumer asked for pixels on the CPU just now.
    fn note_cpu_wanted(&self) {
        self.cpu_wanted.store(
            (self.epoch.elapsed().as_millis() as u64).max(1),
            Ordering::Relaxed,
        );
    }

    fn cpu_wanted_recently(&self) -> bool {
        let last = self.cpu_wanted.load(Ordering::Relaxed);
        last != 0 && (self.epoch.elapsed().as_millis() as u64).saturating_sub(last) < CPU_GRACE_MS
    }
}

/// How often a hidden camera's picture is renewed, so what it shows first when it comes back is recent.
const HIDDEN_FPS: u32 = 1;

pub struct MfCamSource {
    shared: Shared,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// What the engine needs (AUDIT-CAPTURE finding 5): hidden drops samples before the NV12 copy.
    activity: Arc<crate::ActivityGate>,
    /// The last NV12 picture handed out as BGRA (for a consumer that can't take NV12), to convert once.
    bgra: Option<(Arc<Vec<u8>>, VideoFrame)>,
}

impl MfCamSource {
    /// Opens the device with this symbolic link (`device_path`), falling back to the device with
    /// this friendly name only when no link is saved, at about `resolution` and `fps`. A saved link
    /// that does not match any device is an error, never a name lookup. Fails, without side
    /// effects, if it can't deliver pictures.
    /// The device keeps its own rate; only a picture every 1/`canvas_fps` (0 = every picture) is published.
    pub fn start(
        device: &str,
        device_path: Option<&str>,
        resolution: Option<[u32; 2]>,
        fps: Option<u32>,
        canvas_fps: u32,
    ) -> anyhow::Result<Self> {
        let shared = Shared::new();
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let activity = Arc::new(crate::ActivityGate::new());
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        let thread = {
            let (shared, alive, stop, activity) = (
                shared.clone(),
                alive.clone(),
                stop.clone(),
                activity.clone(),
            );
            let device = device.to_string();
            let device_path = device_path.map(str::to_string);
            thread::Builder::new()
                .name("camera".into())
                .spawn(move || {
                    let _mf = match MfSession::start() {
                        Ok(m) => m,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            alive.store(false, Ordering::Relaxed);
                            return;
                        }
                    };
                    let cam =
                        match open(&device, device_path.as_deref(), resolution, fps, canvas_fps) {
                            Ok(c) => c,
                            Err(e) => {
                                let _ = ready_tx.send(Err(e));
                                alive.store(false, Ordering::Relaxed);
                                return;
                            }
                        };
                    // The GPU switch is set before the source is visible to the engine.
                    shared.gpu.store(cam.gpu_capable, Ordering::Relaxed);
                    let _ = ready_tx.send(Ok(()));
                    run(cam, &shared, &stop, canvas_fps, &activity);
                    alive.store(false, Ordering::Relaxed);
                })?
        };
        match ready_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                crate::stuck::reap_or_keep("camera start", thread, crate::stuck::CANCEL_GRACE);
                return Err(e);
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                crate::stuck::reap_or_keep("camera start", thread, crate::stuck::CANCEL_GRACE);
                return Err(anyhow!("the camera didn't open in time"));
            }
        }
        Ok(Self {
            shared,
            alive,
            stop,
            thread: Some(thread),
            activity,
            bgra: None,
        })
    }

    fn frame(&self) -> Option<VideoFrame> {
        let nv12 = self.shared.latest.lock().clone()?;
        let (w, h) = *self.shared.size.lock();
        (w > 0 && h > 0 && nv12.len() == (w * h * 3 / 2) as usize)
            .then(|| VideoFrame::from_nv12(w, h, nv12))
    }
}

impl Source for MfCamSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        // Someone wants the picture on the CPU: a consumer the GPU path can't serve, or the
        // compositor itself when GPU capture is off. The capture thread keeps the CPU copy recent
        // while this lasts (and always makes one when the GPU path is off).
        let f = self.frame()?;
        self.shared.note_cpu_wanted();
        let nv12 = f.src_nv12.clone()?;
        if let Some((k, b)) = &self.bgra {
            if Arc::ptr_eq(k, &nv12) {
                return Some(b.clone());
            }
        }
        let b = f.to_bgra();
        self.bgra = Some((nv12, b.clone()));
        Some(b)
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        // The shared GPU frame when the publication path is live.
        if self.shared.gpu_on() {
            if let Some(f) = self.shared.latest_gpu.lock().clone() {
                return Some(f);
            }
        }
        // No shared frame (GPU capture off, or a path the driver refused): the NV12 planes, for the
        // GPU compositor to convert.
        self.frame()
    }

    fn frame_serial(&self) -> Option<u64> {
        Some(self.shared.serial.load(Ordering::Relaxed))
    }

    fn poll(&mut self) {
        // With the GPU path off the compositor is the CPU consumer: keep its pictures coming.
        if !crate::gpu_capture() {
            self.shared.note_cpu_wanted();
        }
    }

    fn set_activity(&mut self, activity: crate::SourceActivity) {
        if self.activity.matches(activity) {
            return;
        }
        self.activity.set(activity);
        // The pictures stay: a camera shows its next one up to a fifteenth of a second after it is
        // back on screen, and until then there would be a hole in the scene. The capture thread keeps
        // them no older than a second (see `HIDDEN_FPS`).
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for MfCamSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            crate::stuck::reap_or_keep("camera", t, crate::stuck::JOIN_BOUND);
        }
    }
}

fn size_attr(w: u32, h: u32) -> u64 {
    (u64::from(w) << 32) | u64::from(h)
}

fn ratio(attr: u64) -> (u32, u32) {
    ((attr >> 32) as u32, attr as u32)
}

/// Media Foundation, started for the life of one source thread and shut down after everything the
/// thread created is released (declare it first, so it drops last). Every start is balanced, so
/// sources that are restarted or retried do not pile up platform references.
pub(crate) struct MfSession;

impl MfSession {
    pub(crate) fn start() -> anyhow::Result<Self> {
        // SAFETY: plain initialisation calls; COM stays initialised for the rest of the thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).context("Media Foundation didn't start")?;
        }
        Ok(Self)
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        // SAFETY: balances the MFStartup in `start`.
        unsafe {
            let _ = MFShutdown();
        }
    }
}

/// The friendly name of a capture device.
unsafe fn friendly_name(a: &IMFActivate) -> Option<String> {
    let mut p = windows::core::PWSTR::null();
    let mut len = 0u32;
    a.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut p, &mut len)
        .ok()?;
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len as usize));
    CoTaskMemFree(Some(p.0 as *const _));
    Some(s)
}

/// Media Foundation's device interface path: the device *instance*, which survives a friendly-name
/// rename and tells two identical cameras apart. This is the stable address a saved camera stores.
unsafe fn symbolic_link(a: &IMFActivate) -> Option<String> {
    let mut p = windows::core::PWSTR::null();
    let mut len = 0u32;
    a.GetAllocatedString(
        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
        &mut p,
        &mut len,
    )
    .ok()?;
    let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len as usize));
    CoTaskMemFree(Some(p.0 as *const _));
    Some(s)
}

/// Every video capture device Media Foundation reports: the activation for opening it, its
/// friendly name and its symbolic link, in MF order. The caller owns the activations.
///
/// # Safety
/// Starts nothing; every pointer is created here and released before returning.
unsafe fn enumerate() -> Vec<(IMFActivate, String, Option<String>)> {
    let mut out = Vec::new();
    // SAFETY: every pointer is initialised above and released before returning.
    unsafe {
        let mut attrs = None;
        if MFCreateAttributes(&mut attrs, 1).is_err() {
            return out;
        }
        let Some(attrs) = attrs else {
            return out;
        };
        if attrs
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .is_err()
        {
            return out;
        }
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        if MFEnumDeviceSources(&attrs, &mut list, &mut count).is_err() {
            return out;
        }
        for i in 0..count as usize {
            let Some(activate) = (*list.add(i)).clone() else {
                continue;
            };
            let Some(name) = friendly_name(&activate) else {
                continue;
            };
            let path = symbolic_link(&activate);
            out.push((activate, name, path));
        }
        for i in 0..count as usize {
            std::ptr::drop_in_place(list.add(i));
        }
        if !list.is_null() {
            CoTaskMemFree(Some(list as *const _));
        }
    }
    out
}

/// The video capture devices Windows reports, in Media Foundation order, deduplicated by symbolic
/// link when there is one (falling back to the friendly name). Two identical cameras share a name
/// but have different links, so both are offered and each can be picked (design §5.3).
///
/// Enumerating devices starts Media Foundation, so call it from a worker thread.
pub fn list_cameras() -> Vec<CameraInfo> {
    let Ok(_mf) = MfSession::start() else {
        return Vec::new();
    };
    // SAFETY: `enumerate` owns everything it allocates.
    let devices = unsafe { enumerate() };
    let mut cameras: Vec<CameraInfo> = Vec::new();
    for (_, name, path) in devices {
        let id = name.trim().to_string();
        if id.is_empty() {
            continue;
        }
        let duplicate = match path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(link) => cameras.iter().any(|c| {
                c.device_path
                    .as_deref()
                    .is_some_and(|p| p.eq_ignore_ascii_case(link))
            }),
            None => cameras
                .iter()
                .any(|c| c.id.eq_ignore_ascii_case(&id) && c.device_path.is_none()),
        };
        if duplicate {
            continue;
        }
        cameras.push(CameraInfo {
            id,
            name,
            device_path: path,
        });
    }
    cameras
}

/// The friendly name of the device whose symbolic link is `path`, or `None` when the device is not
/// present. Used to hand an FFmpeg fallback the *same* device a saved path names: FFmpeg addresses
/// cameras by name, and a name lookup alone would be the silent retarget.
///
/// The `Err` case means Media Foundation itself did not start, which is not "device not found".
pub fn friendly_name_of_path(path: &str) -> anyhow::Result<Option<String>> {
    let want = path.trim();
    if want.is_empty() {
        return Ok(None);
    }
    let _mf = MfSession::start()
        .context("Media Foundation didn't start, so the saved camera can't be resolved")?;
    // SAFETY: `enumerate` owns everything it allocates.
    let devices = unsafe { enumerate() };
    Ok(devices
        .into_iter()
        .find(|(_, _, link)| is_link(link.as_deref(), want))
        .map(|(_, name, _)| name.trim().to_string())
        .filter(|name| !name.is_empty()))
}

fn is_link(link: Option<&str>, want: &str) -> bool {
    link.is_some_and(|link| link.trim().eq_ignore_ascii_case(want))
}

/// A D3D11 video device and the manager that lets the source reader put its pictures on it.
type GpuDevice = (ID3D11Device, ID3D11DeviceContext, IMFDXGIDeviceManager);

/// Creates the device/manager the camera reader uses, if this machine has a hardware video device.
fn gpu_device() -> Option<GpuDevice> {
    // SAFETY: plain device and manager creation; any failure keeps the CPU path.
    unsafe {
        let (mut d, mut c) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut c),
        )
        .ok()?;
        let (d, c) = (d?, c?);
        if let Ok(mt) = d.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut token = 0u32;
        let mut m = None;
        MFCreateDXGIDeviceManager(&mut token, &mut m).ok()?;
        let m = m?;
        m.ResetDevice(&d, token).ok()?;
        Some((d, c, m))
    }
}

/// A camera reader with the device state its pictures may live on.
struct Camera {
    reader: IMFSourceReader,
    device: Option<ID3D11Device>,
    ctx: Option<ID3D11DeviceContext>,
    /// Kept alive: the reader uses the device through it.
    _manager: Option<IMFDXGIDeviceManager>,
    /// A hardware reader is in use and the colour space is safe to convert on the GPU.
    gpu_capable: bool,
    /// NV12 to BGRA on the same device, into the shared ring; made at open so a failure falls back
    /// to the CPU path before the camera is declared running.
    gpu: Option<GpuOut>,
    size: (u32, u32),
    /// The rate the pictures are published at (the video processor's content description).
    fps: u32,
}

/// Opens the camera on the GPU when possible, and on the proven CPU NV12 path when the device
/// manager, the driver's format conversion or the GPU conversion refuses. Only a camera that
/// delivers no pictures at all fails.
fn open(
    device: &str,
    device_path: Option<&str>,
    resolution: Option<[u32; 2]>,
    fps: Option<u32>,
    canvas_fps: u32,
) -> anyhow::Result<Camera> {
    let rate = if canvas_fps == 0 {
        fps.unwrap_or(30).max(1)
    } else {
        canvas_fps
    };
    if let Some(gpu) = gpu_device() {
        match open_with(device, device_path, resolution, fps, rate, Some(gpu)) {
            Ok(c) => return Ok(c),
            Err(e) => log::info!(
                "camera '{device}': keeping pictures on the GPU unavailable ({e:#}); reading them into memory"
            ),
        }
    } else {
        log::info!("camera '{device}': no Direct3D 11 video device; reading pictures into memory");
    }
    open_with(device, device_path, resolution, fps, rate, None)
}

fn open_with(
    device: &str,
    device_path: Option<&str>,
    resolution: Option<[u32; 2]>,
    fps: Option<u32>,
    rate: u32,
    gpu: Option<GpuDevice>,
) -> anyhow::Result<Camera> {
    unsafe {
        let devices = enumerate();
        // A saved path is the only key: when it misses, the answer is "device not found" and the
        // friendly name is never consulted (that would open whatever camera carries the name now).
        let activate = match device_path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(path) => devices
                .iter()
                .find(|(_, _, link)| is_link(link.as_deref(), path))
                .map(|(activate, _, _)| activate)
                .ok_or_else(|| anyhow!("device not found: camera \"{device}\" (path {path})"))?,
            None => {
                let want = device.trim().to_lowercase();
                devices
                    .iter()
                    .find(|(_, name, _)| name.trim().to_lowercase() == want)
                    .map(|(activate, _, _)| activate)
                    .ok_or_else(|| anyhow!("camera '{device}' isn't a Media Foundation device"))?
            }
        };
        let source: IMFMediaSource = activate.ActivateObject()?;
        let (gpu_device, ctx, manager) = match gpu {
            Some((d, c, m)) => (Some(d), Some(c), Some(m)),
            None => (None, None, None),
        };

        let mut ra = None;
        MFCreateAttributes(&mut ra, 4)?;
        let ra = ra.ok_or_else(|| anyhow!("no attributes"))?;
        if let Some(m) = &manager {
            // The reader decodes/converts into DXGI surfaces on our device, keeping NV12 on the GPU.
            ra.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, m)?;
            ra.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        } else {
            // Colour conversion (YUY2 and the like to NV12) and Motion JPEG decoding in software.
            ra.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        }
        let _ = ra.SetUINT32(&MF_LOW_LATENCY, 1);
        let reader = MFCreateSourceReaderFromMediaSource(&source, &ra)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

        // The device's own format that is closest to what was asked for (size first, then frame rate;
        // uncompressed over Motion JPEG when equal, since there is nothing to decode).
        let (want_w, want_h) = resolution.map(|[w, h]| (w, h)).unwrap_or((1920, 1080));
        // "Automatic" follows the canvas clock. Asking for 30 on a 60 fps canvas picked a
        // 30 fps mode even when the same camera offered 60 fps at the chosen resolution.
        let want_fps = fps.unwrap_or(rate).max(1);
        let mut best: Option<(u64, IMFMediaType)> = None;
        let mut i = 0;
        while let Ok(t) = reader.GetNativeMediaType(stream, i) {
            i += 1;
            let Ok(sz) = t.GetUINT64(&MF_MT_FRAME_SIZE) else {
                continue;
            };
            let (w, h) = ratio(sz);
            let rate = t
                .GetUINT64(&MF_MT_FRAME_RATE)
                .map(ratio)
                .map(|(n, d)| n as f64 / d.max(1) as f64)
                .unwrap_or(0.0);
            let sub = t.GetGUID(&MF_MT_SUBTYPE).unwrap_or(GUID::zeroed());
            let size_miss = u64::from(w.abs_diff(want_w)) + u64::from(h.abs_diff(want_h));
            let rate_miss = ((rate - f64::from(want_fps)).abs() * 10.0) as u64
                + if rate + 0.5 < f64::from(want_fps) {
                    100_000
                } else {
                    0
                };
            let compressed = u64::from(sub == MFVideoFormat_MJPG);
            let score = size_miss * 1_000_000 + rate_miss * 10 + compressed;
            if best.as_ref().is_none_or(|(s, _)| score < *s) {
                best = Some((score, t));
            }
        }
        let (_, native) = best.ok_or_else(|| anyhow!("the camera lists no formats"))?;
        let selected_fps = native
            .GetUINT64(&MF_MT_FRAME_RATE)
            .map(ratio)
            .map(|(n, d)| n as f64 / d.max(1) as f64)
            .unwrap_or(0.0);
        reader
            .SetCurrentMediaType(stream, None, &native)
            .context("the camera refused its own format")?;

        let (w, h) = ratio(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        out.SetUINT64(&MF_MT_FRAME_SIZE, size_attr(w, h))?;
        reader
            .SetCurrentMediaType(stream, None, &out)
            .context("can't turn the camera's pictures into NV12")?;
        let _ = reader.SetStreamSelection(stream, true);

        let got = reader
            .GetCurrentMediaType(stream)
            .unwrap_or_else(|_| native.clone());
        let (w, h) = got
            .GetUINT64(&MF_MT_FRAME_SIZE)
            .map(ratio)
            .unwrap_or((w, h));
        let (w, h) = (w & !1, h & !1);
        // The GPU conversion is BT.709 limited SDR only (the camera's own type rarely says; an
        // unlabelled type is treated as BT.709 SDR, as the CPU path already does).
        let sdr_709 = sdr_709_ok(&native) && sdr_709_ok(&got);
        // Make the conversion now, so a colour-space or ring failure falls back before the source
        // reports ready. The reader stays on the GPU device even then; its DXGI pictures are read back.
        let gpu = if manager.is_some() && sdr_709 {
            match (gpu_device.as_ref(), ctx.as_ref()) {
                (Some(d), Some(c)) => match GpuOut::new(d, c, w, h, rate) {
                    Ok(g) => Some(g),
                    Err(e) => {
                        log::info!(
                            "camera '{device}': GPU conversion unavailable ({e:#}); reading pictures into memory"
                        );
                        None
                    }
                },
                _ => None,
            }
        } else {
            None
        };
        let gpu_capable = gpu.is_some();
        log::info!(
            "camera '{device}' opened in process: {w}x{h} at {selected_fps:.2} fps, {}",
            if gpu_capable {
                "pictures kept on the GPU"
            } else if manager.is_some() {
                "pictures read into memory"
            } else {
                "software decoding, pictures read into memory"
            }
        );
        Ok(Camera {
            reader,
            device: gpu_device,
            ctx,
            _manager: manager,
            gpu_capable,
            gpu,
            size: (w, h),
            fps: rate,
        })
    }
}

fn run(
    mut cam: Camera,
    shared: &Shared,
    stop: &AtomicBool,
    canvas_fps: u32,
    activity: &crate::ActivityGate,
) {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut failures = 0;
    let mut dims = cam.size;
    let mut pacer = FramePacer::new(canvas_fps);
    let mut hidden_pacer = FramePacer::new(HIDDEN_FPS);
    let mut gpu = cam.gpu.take();
    let mut gpu_failed = false;
    let mut cpu_primed = false;
    // The read-back fallback's staging texture, reused across pictures.
    let mut staging = None;
    // The memory of the picture before the one on show.
    let mut spare: Option<Arc<Vec<u8>>> = None;
    // Source surfaces the GPU may still be reading (the camera reader reuses its pool).
    let mut held = HeldQueue::default();
    while !stop.load(Ordering::Relaxed) {
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        let r = unsafe {
            cam.reader
                .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
        };
        if r.is_err()
            || flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0
            || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0
        {
            break; // the device went away: the source reports itself dead and the engine restarts it
        }
        let Some(sample) = sample else {
            failures += 1;
            if failures > 600 {
                break;
            }
            continue;
        };
        failures = 0;
        // Hidden source (AUDIT-CAPTURE finding 5): the device keeps its own rate, but no NV12 copy
        // and no publish. The reset makes the first sample after the re-show publish at once, and
        // the priming CPU picture is made again (the hide dropped the published ones).
        let hidden = !activity.video();
        if hidden {
            pacer.reset();
            if !hidden_pacer.due(Instant::now()) {
                continue;
            }
        } else {
            hidden_pacer.reset();
        }
        // The size only changes with a type change, which the reader flags; ask for it just then.
        if dims == (0, 0) || flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            dims = unsafe {
                match cam
                    .reader
                    .GetCurrentMediaType(stream)
                    .and_then(|t| t.GetUINT64(&MF_MT_FRAME_SIZE))
                {
                    Ok(sz) => {
                        let (w, h) = ratio(sz);
                        (w & !1, h & !1)
                    }
                    Err(_) => continue,
                }
            };
        }
        let (w, h) = dims;
        // Decoded at the device's rate, but the canvas can't use more than its own: drop the rest before
        // converting or copying them.
        if !hidden && !pacer.due(Instant::now()) {
            continue;
        }
        // Keep the picture on the GPU when the compositor can take a shared texture: the same video
        // processor conversion the media source uses goes straight into a shared ring slot.
        let mut gpu_now = cam.gpu_capable && !gpu_failed && crate::gpu_capture();
        let mut published = false;
        if gpu_now {
            match unsafe {
                publish_gpu_sample(
                    cam.device.as_ref(),
                    cam.ctx.as_ref(),
                    &mut gpu,
                    dims,
                    cam.fps,
                    &sample,
                )
            } {
                GpuPublish::Published(f, held_sample) => {
                    // The reader may reuse the surface once it is dropped: hold it until the GPU is
                    // done with it. A GPU that never finishes is a broken device, not a slow frame.
                    match cam.ctx.as_ref().map(|c| held.push(c, held_sample)) {
                        Some(Ok(())) => {
                            *shared.latest_gpu.lock() = Some(f);
                            shared.published();
                            published = true;
                        }
                        Some(Err(e)) => {
                            log::warn!(
                                "camera: keeping pictures on the GPU failed ({e:#}); reading them into memory instead"
                            );
                            gpu_failed = true;
                            gpu_now = false;
                            shared.gpu.store(false, Ordering::Relaxed);
                            *shared.latest_gpu.lock() = None;
                        }
                        // No context to hold the sample on: the GPU path cannot be trusted.
                        None => {
                            gpu_failed = true;
                            gpu_now = false;
                            *shared.latest_gpu.lock() = None;
                        }
                    }
                }
                // Every shared slot is still held by the consumer, which therefore has pictures enough:
                // this one is dropped. Reading it into memory would cost the GPU more, right when it
                // is behind.
                GpuPublish::Busy => {}
                GpuPublish::NoGpu => {
                    log::warn!(
                        "camera: keeping pictures on the GPU failed; reading them into memory instead"
                    );
                    gpu_failed = true;
                    gpu_now = false;
                    // Stop offering the stale shared picture: the engine must see `None` and take
                    // the memory frame.
                    shared.gpu.store(false, Ordering::Relaxed);
                    *shared.latest_gpu.lock() = None;
                }
            }
        }
        // One CPU picture is always made (a fallback for a consumer the GPU path can't serve), and
        // more only while somebody asks for them.
        let cpu_needed = (!published && !gpu_now) || !cpu_primed || shared.cpu_wanted_recently();
        if !cpu_needed {
            held.reap(cam.ctx.as_ref());
            continue;
        }
        // Reuse the previous picture's buffer once nothing else holds it (no allocation, page faults
        // or clearing per frame at 3 MB a picture).
        // The picture on show stays where it is until the next one is complete: taking its memory for
        // the copy would leave whoever looks meanwhile with no picture at all.
        let mut buf = spare
            .take()
            .and_then(|a| Arc::try_unwrap(a).ok())
            .unwrap_or_default();
        if unsafe {
            copy_nv12(
                &sample,
                w,
                h,
                cam.device.as_ref(),
                cam.ctx.as_ref(),
                &mut staging,
                &mut buf,
            )
        } {
            *shared.size.lock() = (w, h);
            spare = shared.latest.lock().replace(Arc::new(buf));
            // Beside a GPU picture this is its CPU copy, not a new one.
            if !published {
                shared.published();
            }
            cpu_primed = true;
        }
        held.reap(cam.ctx.as_ref());
    }
}

/// Publishes frames on a fixed schedule at `fps`, independent of the rate they arrive at.
///
/// Testing "at least 1/fps since the last one" quantizes to the source's own frame interval: a 144 fps
/// source on a 60 fps canvas lets one frame through every third (~48/s), and 90 fps every second (~45/s).
/// Keeping the next slot instead lets the first frame landing in each 1/60 s window through, so a faster
/// source still fills the canvas rate.
pub(crate) struct FramePacer {
    next: Option<Instant>,
    /// `None` when `fps` is 0: every frame is published (the source's own rate).
    gap: Option<Duration>,
}

impl FramePacer {
    pub(crate) fn new(fps: u32) -> Self {
        Self {
            next: None,
            gap: (fps > 0).then(|| {
                Duration::from_secs_f64(1.0 / f64::from(fps)).max(Duration::from_nanos(1))
            }),
        }
    }

    /// Makes the next arriving frame publish at once (a resumed source must not wait for the old
    /// phase, which may be most of a second away after a long hide).
    pub(crate) fn reset(&mut self) {
        self.next = None;
    }

    /// Whether a frame that arrived at `now` should be published, moving the schedule on when it is.
    pub(crate) fn due(&mut self, now: Instant) -> bool {
        let Some(gap) = self.gap else {
            return true;
        };
        let Some(next) = self.next else {
            // The first frame is always published, and its arrival sets the phase.
            self.next = Some(now + gap);
            return true;
        };
        // A millisecond of early arrival is tolerated, as before.
        if now + Duration::from_millis(1) < next {
            return false;
        }
        // The next slot after `now`, in whole intervals. A long stall (many intervals behind, e.g. after
        // a seek) restarts the schedule from here instead of firing a burst to catch up.
        let mut slot = next + gap;
        if now.saturating_duration_since(slot) > gap {
            slot = now + gap;
        } else {
            while slot <= now {
                slot += gap;
            }
        }
        self.next = Some(slot);
        true
    }
}

/// The sample's NV12 planes, packed without row padding.
///
/// A picture the device manager kept on the GPU (an `IMFDXGIBuffer`) is copied back through a staging
/// texture; a software picture is read from its contiguous buffer. Both paths fill every byte of `out`
/// before returning `true`.
unsafe fn copy_nv12(
    sample: &IMFSample,
    w: u32,
    h: u32,
    device: Option<&ID3D11Device>,
    ctx: Option<&ID3D11DeviceContext>,
    staging: &mut Option<(ID3D11Texture2D, u32, u32)>,
    out: &mut Vec<u8>,
) -> bool {
    if let Ok(buffer) = sample.GetBufferByIndex(0) {
        if let Ok(dxgi) = buffer.cast::<IMFDXGIBuffer>() {
            let (Some(device), Some(ctx)) = (device, ctx) else {
                return false;
            };
            return copy_dxgi_nv12(device, ctx, &dxgi, w as usize, h as usize, staging, out);
        }
    }
    let Ok(buffer) = sample.ConvertToContiguousBuffer() else {
        return false;
    };
    let (w, h) = (w as usize, h as usize);
    // Every byte is written below (or the function reports failure), so no clearing is needed.
    let len = w * h * 3 / 2;
    out.clear();
    out.reserve_exact(len);
    let dst = out.as_mut_ptr();
    if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
        let mut scan = std::ptr::null_mut();
        let mut pitch = 0i32;
        if b2.Lock2D(&mut scan, &mut pitch).is_err() {
            return false;
        }
        let pitch_abs = pitch.unsigned_abs() as usize;
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| log::info!("camera picture: {w}x{h}, row pitch {pitch}"));
        if pitch >= 0 && pitch_abs == w {
            // No row padding: both planes in one copy.
            std::ptr::copy_nonoverlapping(scan as *const u8, dst, len);
        } else {
            // A bottom-up buffer has a negative pitch and `scan` at its first row in memory order; NV12 from
            // cameras is top-down, so a negative pitch is handled by walking the rows from the other end.
            let row = |plane_base: *const u8, r: usize| -> *const u8 {
                if pitch >= 0 {
                    plane_base.add(r * pitch_abs)
                } else {
                    plane_base.sub(r * pitch_abs)
                }
            };
            let chroma_base = if pitch >= 0 {
                scan.add(pitch_abs * h)
            } else {
                scan.sub(pitch_abs * h)
            } as *const u8;
            for r in 0..h {
                std::ptr::copy_nonoverlapping(row(scan as *const u8, r), dst.add(r * w), w);
            }
            for r in 0..h / 2 {
                std::ptr::copy_nonoverlapping(row(chroma_base, r), dst.add(w * h + r * w), w);
            }
        }
        let _ = b2.Unlock2D();
        out.set_len(len);
        return true;
    }
    // Packed buffer: the planes follow each other with a row length of the width.
    let mut data = std::ptr::null_mut();
    let mut got = 0u32;
    if buffer.Lock(&mut data, None, Some(&mut got)).is_err() {
        return false;
    }
    let ok = got as usize >= len;
    if ok {
        std::ptr::copy_nonoverlapping(data, dst, len);
        out.set_len(len);
    }
    let _ = buffer.Unlock();
    ok
}

/// Copies an NV12 DXGI surface back to packed NV12, cropping the reader's padded rows.
unsafe fn copy_dxgi_nv12(
    device: &ID3D11Device,
    ctx: &ID3D11DeviceContext,
    dxgi: &IMFDXGIBuffer,
    w: usize,
    h: usize,
    staging: &mut Option<(ID3D11Texture2D, u32, u32)>,
    out: &mut Vec<u8>,
) -> bool {
    let mut raw = std::ptr::null_mut();
    if dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw).is_err() || raw.is_null() {
        return false;
    }
    let tex = ID3D11Texture2D::from_raw(raw);
    let Ok(sub) = dxgi.GetSubresourceIndex() else {
        return false;
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    tex.GetDesc(&mut desc);
    if desc.Format != DXGI_FORMAT_NV12 || (desc.Width as usize) < w || (desc.Height as usize) < h {
        return false;
    }
    let staging = match staging {
        Some((t, sw, sh)) if (*sw, *sh) == (desc.Width, desc.Height) => t.clone(),
        _ => {
            let sd = D3D11_TEXTURE2D_DESC {
                Width: desc.Width,
                Height: desc.Height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut t = None;
            if device.CreateTexture2D(&sd, None, Some(&mut t)).is_err() {
                return false;
            }
            let Some(t) = t else {
                return false;
            };
            *staging = Some((t.clone(), desc.Width, desc.Height));
            t
        }
    };
    ctx.CopySubresourceRegion(&staging, 0, 0, 0, 0, &tex, sub, None);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    if ctx
        .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        .is_err()
    {
        return false;
    }
    let pitch = mapped.RowPitch as usize;
    let base = mapped.pData as *const u8;
    let len = w * h * 3 / 2;
    out.clear();
    out.reserve_exact(len);
    for y in 0..h {
        std::ptr::copy_nonoverlapping(base.add(y * pitch), out.as_mut_ptr().add(y * w), w);
    }
    // The chroma plane follows the luma plane in the texture's full (aligned) height.
    let uv = base.add(pitch * desc.Height as usize);
    for y in 0..h / 2 {
        std::ptr::copy_nonoverlapping(uv.add(y * pitch), out.as_mut_ptr().add(w * h + y * w), w);
    }
    ctx.Unmap(&staging, 0);
    out.set_len(len);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_convert::testutil::{
        device, dxgi_sample, nv12_texture, open_shared, read_bgra, synthetic_nv12, wait_for_gpu,
    };

    #[test]
    fn the_first_frame_is_published_and_the_schedule_holds() {
        let t0 = Instant::now();
        let gap = Duration::from_secs_f64(1.0 / 30.0);
        let mut pacer = FramePacer::new(30);
        // The first picture is always published, then at most one per 1/fps (1 ms early is tolerated).
        assert!(pacer.due(t0));
        assert!(!pacer.due(t0 + gap - Duration::from_millis(2)));
        assert!(pacer.due(t0 + gap - Duration::from_millis(1)));
        // That publish took the slot after it, so the same instant doesn't publish twice.
        assert!(!pacer.due(t0 + gap));
        // No cap: every picture is published, however close together.
        let mut every = FramePacer::new(0);
        assert!(every.due(t0));
        assert!(every.due(t0));
        assert!(every.due(t0 + Duration::from_millis(1)));
    }

    #[test]
    fn sources_above_the_canvas_still_publish_at_its_rate() {
        // One second of arrivals at each source rate, against a 60 fps canvas. The old "last + gap"
        // test gave ~37.5/s at 75 Hz, ~45/s at 90 Hz, ~48/s at 144 Hz and ~55/s at 165 Hz.
        for hz in [75u32, 90, 144, 165] {
            let t0 = Instant::now();
            let step = Duration::from_secs_f64(1.0 / f64::from(hz));
            let mut pacer = FramePacer::new(60);
            let mut published = 0;
            for i in 0..hz {
                if pacer.due(t0 + step * i) {
                    published += 1;
                }
            }
            assert!(
                (59..=61).contains(&published),
                "a {hz} Hz source should publish ~60/s, not {published}/s"
            );
        }
    }

    #[test]
    fn a_stall_restarts_the_schedule_without_a_burst() {
        let t0 = Instant::now();
        let mut pacer = FramePacer::new(60);
        assert!(pacer.due(t0));
        // Far behind (a seek, a stall): one picture now, then the schedule starts again from it.
        assert!(pacer.due(t0 + Duration::from_secs(2)));
        assert!(!pacer.due(t0 + Duration::from_secs(2) + Duration::from_millis(2)));
    }

    fn memory_sample(nv12: &[u8]) -> IMFSample {
        // SAFETY: a memory buffer and sample holding exactly `nv12`; both are returned owned.
        unsafe {
            let sample = MFCreateSample().expect("sample");
            let buffer = MFCreateMemoryBuffer(nv12.len() as u32).expect("buffer");
            let mut p = std::ptr::null_mut();
            let mut got = 0u32;
            buffer.Lock(&mut p, None, Some(&mut got)).expect("lock");
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), p, nv12.len());
            buffer.Unlock().expect("unlock");
            buffer
                .SetCurrentLength(nv12.len() as u32)
                .expect("buffer length");
            sample.AddBuffer(&buffer).expect("add buffer");
            sample
        }
    }

    /// A software/CPU sample must be refused by the GPU path and read back byte-for-byte by the CPU
    /// fallback: this is what a driver that refused the device manager (or a software decoder) hands
    /// over.
    #[test]
    fn a_software_sample_is_refused_and_read_by_the_cpu_fallback() {
        let _gpu = crate::gpu_test_lock::serial();
        let _mf = MfSession::start().expect("Media Foundation");
        let (w, h) = (16u32, 8u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let sample = memory_sample(&nv12);
        let dev = device();
        let (d, c) = match &dev {
            Some((d, c)) => (Some(d), Some(c)),
            None => (None, None),
        };
        let mut gpu = None;
        let refused = unsafe { publish_gpu_sample(d, c, &mut gpu, (w, h), 60, &sample) };
        assert!(
            matches!(refused, GpuPublish::NoGpu),
            "a memory sample must not take the GPU path"
        );
        assert!(gpu.is_none(), "no GPU converter should be built for it");
        let mut out = Vec::new();
        let mut staging = None;
        let ok = unsafe { copy_nv12(&sample, w, h, d, c, &mut staging, &mut out) };
        assert!(ok, "the CPU fallback must read the sample");
        assert_eq!(out, nv12);
    }

    /// A picture the device manager kept on the GPU must read back to the same NV12: this is the
    /// fallback when the shared conversion fails after the camera opened on the GPU device.
    #[test]
    fn a_dxgi_sample_reads_back_to_the_same_nv12() {
        let _gpu = crate::gpu_test_lock::serial();
        let _mf = MfSession::start().expect("Media Foundation");
        let Some((device, ctx)) = device() else {
            eprintln!("no Direct3D 11 video device: skipping the DXGI read-back test");
            return;
        };
        let (w, h) = (64u32, 48u32);
        let nv12 = synthetic_nv12(w as usize, h as usize);
        let tex = nv12_texture(&device, w, h, &nv12);
        // SAFETY: the texture outlives the buffer and sample.
        let (sample, _buffer) = dxgi_sample(&tex, 0);
        let mut out = Vec::new();
        let mut staging = None;
        let ok = unsafe {
            copy_nv12(
                &sample,
                w,
                h,
                Some(&device),
                Some(&ctx),
                &mut staging,
                &mut out,
            )
        };
        assert!(ok, "the DXGI surface must read back");
        assert_eq!(out, nv12, "the read-back must not change the picture");
    }

    /// A real camera, when one is named in `FERROUS_TEST_CAMERA` (its friendly name): each frame's
    /// shared picture must be the CPU conversion of the same sample, within the video processor's
    /// rounding, and the camera must open on the GPU path. Skipped without hardware, since no camera
    /// is available in CI.
    #[test]
    fn real_camera_frame_matches_the_cpu_path_if_available() {
        let _gpu = crate::gpu_test_lock::serial();
        let Some(name) = std::env::var_os("FERROUS_TEST_CAMERA") else {
            eprintln!("FERROUS_TEST_CAMERA not set: skipping the real-camera comparison");
            return;
        };
        let name = name.to_string_lossy();
        let _mf = MfSession::start().expect("Media Foundation");
        let mut cam = open(&name, None, None, None, 60).expect("open the test camera");
        if !cam.gpu_capable {
            eprintln!(
                "camera '{name}' took the CPU path (driver refused the device manager or the colour isn't BT.709 SDR); skipping"
            );
            return;
        }
        let mut gpu = cam.gpu.take();
        let (device, ctx) = (cam.device.clone(), cam.ctx.clone());
        let (w, h) = cam.size;
        let mut compared = 0;
        while compared < 4 {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: the reader is used on this thread only; a null sample means no picture yet.
            unsafe {
                cam.reader
                    .ReadSample(
                        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                        0,
                        None,
                        Some(&mut flags),
                        None,
                        Some(&mut sample),
                    )
                    .expect("read sample");
            }
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0
                || flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0
            {
                break;
            }
            let Some(sample) = sample else { continue };
            let frame = match unsafe {
                publish_gpu_sample(device.as_ref(), ctx.as_ref(), &mut gpu, (w, h), 60, &sample)
            } {
                GpuPublish::Published(f, held) => {
                    if let Some(ctx) = ctx.as_ref() {
                        wait_for_gpu(ctx, &held);
                    }
                    f
                }
                GpuPublish::Busy => continue,
                GpuPublish::NoGpu => {
                    eprintln!("the camera's sample refused the GPU path");
                    break;
                }
            };
            let shared_tex =
                open_shared(device.as_ref().unwrap(), &frame).expect("open the shared texture");
            let got = read_bgra(
                device.as_ref().unwrap(),
                ctx.as_ref().unwrap(),
                &shared_tex,
                w,
                h,
            );
            let mut nv12 = Vec::new();
            let mut staging = None;
            assert!(
                unsafe {
                    copy_nv12(
                        &sample,
                        w,
                        h,
                        device.as_ref(),
                        ctx.as_ref(),
                        &mut staging,
                        &mut nv12,
                    )
                },
                "the camera sample must read back to the CPU"
            );
            let mut cpu = vec![0u8; (w * h * 4) as usize];
            ferrous_core::nv12_to_bgra(&nv12, w as usize, h as usize, &mut cpu);
            let mut worst = 0i32;
            for (g, c) in got
                .as_chunks::<4>()
                .0
                .iter()
                .zip(cpu.as_chunks::<4>().0.iter())
            {
                for i in 0..3 {
                    worst = worst.max((g[i] as i32 - c[i] as i32).abs());
                }
            }
            assert!(
                worst <= 3,
                "the camera frame is {worst} LSB from the CPU path (max 3 allowed)"
            );
            compared += 1;
        }
        assert!(compared > 0, "no camera frame was read");
    }
}
