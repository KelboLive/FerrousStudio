//! Webcams read in this process through Media Foundation, as NV12.
//!
//! The FFmpeg route (DirectShow, converted to BGRA, 8 MB a frame down a pipe at 1080p) costs a helper process,
//! a CPU colour conversion and a pipe. Here the device's own format (YUY2, NV12 or Motion JPEG) is turned into
//! NV12 by Media Foundation's source reader (the GPU video engine decodes Motion JPEG where the driver has one),
//! and the GPU compositor converts that to colour only where it is drawn, like a Ferrous Link picture.
//!
//! Used for every device with no audio of its own unless `FERROUS_FFMPEG_CAMERA` is set; if it can't start
//! (device not found, no usable format), the FFmpeg route takes over.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use ferrous_core::VideoFrame;
use parking_lot::Mutex;
use windows::core::{Interface, GUID};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

use crate::{CameraInfo, Source};

pub struct MfCamSource {
    latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    size: Arc<Mutex<(u32, u32)>>,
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
        let latest: Arc<Mutex<Option<Arc<Vec<u8>>>>> = Arc::default();
        let size = Arc::new(Mutex::new((0u32, 0u32)));
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let activity = Arc::new(crate::ActivityGate::new());
        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
        let thread = {
            let (latest, size, alive, stop, activity) = (
                latest.clone(),
                size.clone(),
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
                    let reader = match open(&device, device_path.as_deref(), resolution, fps) {
                        Ok(r) => r,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            alive.store(false, Ordering::Relaxed);
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));
                    run(reader, &latest, &size, &stop, canvas_fps, &activity);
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
            latest,
            size,
            alive,
            stop,
            thread: Some(thread),
            activity,
            bgra: None,
        })
    }

    fn frame(&self) -> Option<VideoFrame> {
        let nv12 = self.latest.lock().clone()?;
        let (w, h) = *self.size.lock();
        (w > 0 && h > 0 && nv12.len() == (w * h * 3 / 2) as usize)
            .then(|| VideoFrame::from_nv12(w, h, nv12))
    }
}

impl Source for MfCamSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        let f = self.frame()?;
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
        self.frame()
    }

    fn set_activity(&mut self, activity: crate::SourceActivity) {
        if self.activity.matches(activity) {
            return;
        }
        self.activity.set(activity);
        if !activity.video {
            // No pre-hide picture may be served when video resumes; the next sample republishes.
            *self.latest.lock() = None;
            self.bgra = None;
        }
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
    MfSession::start()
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

fn open(
    device: &str,
    device_path: Option<&str>,
    resolution: Option<[u32; 2]>,
    fps: Option<u32>,
) -> anyhow::Result<IMFSourceReader> {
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

        let mut ra = None;
        MFCreateAttributes(&mut ra, 3)?;
        let ra = ra.ok_or_else(|| anyhow!("no attributes"))?;
        // Colour conversion (YUY2 and the like to NV12) and Motion JPEG decoding by the reader itself.
        ra.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let _ = ra.SetUINT32(&MF_LOW_LATENCY, 1);
        let reader = MFCreateSourceReaderFromMediaSource(&source, &ra)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

        // The device's own format that is closest to what was asked for (size first, then frame rate;
        // uncompressed over Motion JPEG when equal, since there is nothing to decode).
        let (want_w, want_h) = resolution.map(|[w, h]| (w, h)).unwrap_or((1920, 1080));
        let want_fps = fps.unwrap_or(30).max(1);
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
        log::info!("camera '{device}' opened in process: {w}x{h}");
        Ok(reader)
    }
}

fn run(
    reader: IMFSourceReader,
    latest: &Mutex<Option<Arc<Vec<u8>>>>,
    size: &Mutex<(u32, u32)>,
    stop: &AtomicBool,
    canvas_fps: u32,
    activity: &crate::ActivityGate,
) {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut failures = 0;
    let mut dims = (0u32, 0u32);
    let mut pacer = FramePacer::new(canvas_fps);
    while !stop.load(Ordering::Relaxed) {
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        let r = unsafe {
            reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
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
        // and no publish. The reset makes the first sample after the re-show publish at once.
        if !activity.video() {
            pacer.reset();
            continue;
        }
        // The size only changes with a type change, which the reader flags; ask for it just then.
        if dims == (0, 0) || flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            dims = unsafe {
                match reader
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
        // copying them (at 3 MB a picture, this is most of the per-frame work).
        if !pacer.due(Instant::now()) {
            continue;
        }
        // Reuse the previous picture's buffer once nothing else holds it (no allocation, page faults
        // or clearing per frame at 3 MB a picture).
        let mut buf = latest
            .lock()
            .take()
            .and_then(|a| Arc::try_unwrap(a).ok())
            .unwrap_or_default();
        if unsafe { copy_nv12(&sample, w, h, &mut buf) } {
            *size.lock() = (w, h);
            *latest.lock() = Some(Arc::new(buf));
        }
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
unsafe fn copy_nv12(sample: &IMFSample, w: u32, h: u32, out: &mut Vec<u8>) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
