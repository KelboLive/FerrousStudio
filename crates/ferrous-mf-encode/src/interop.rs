//! One encoder session: opening an encoder that Windows offers, handing it pictures and taking the
//! compressed ones. All the unsafe calls into Media Foundation are here and in [`crate::probe`].
//!
//! Media Foundation has two kinds of encoder. A **synchronous** one (Microsoft's own software
//! encoder) takes a picture and is then asked for output until it has none. An **asynchronous** one
//! (every graphics card's) says with events when it wants a picture and when it has one ready; it
//! refuses calls it did not ask for. [`MftSession`] drives either, so the software encoder can prove
//! the shared part on a machine with no graphics card.
//!
//! A session belongs to the thread that opened it. [`crate::Encoder`] gives it one.

use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{Interface, GUID};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;

use crate::{probe, pts_frames_to_100ns, Codec, Config, Error, OwnedPacket, Rate, Result};

/// How long a finishing encoder may take to hand over what it still holds. A wedged driver must not
/// hold up the end of a recording for ever.
const DRAIN: Duration = Duration::from_secs(3);

/// A picture to compress, at the size in [`Config::input`].
#[derive(Clone)]
pub enum Picture {
    /// NV12 in memory: the brightness rows, then the colour rows, with no padding.
    Nv12(Arc<Vec<u8>>),
    /// An NV12 texture on the session's own device ([`MftSession::device`]). It must not be drawn on
    /// again until its packet has come out.
    Texture(ID3D11Texture2D, u32),
}

// SAFETY: a D3D11 texture may be used from any thread; the session turns on the device's own lock.
unsafe impl Send for Picture {}

/// Media Foundation and COM, started for this thread and stopped when dropped.
pub(crate) struct Runtime {
    com: bool,
}

impl Runtime {
    pub(crate) fn start() -> Result<Self> {
        // SAFETY: both may be called repeatedly; every success is balanced in `drop`.
        unsafe {
            // A thread that is already set up the other way keeps its way: Media Foundation works
            // in both, and this call then has nothing to undo.
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                if com {
                    CoUninitialize();
                }
                return Err(Error::windows("MFStartup", e));
            }
            Ok(Self { com })
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: balances `start`, on the same thread.
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

/// Which encoder to open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// The one on the graphics card with this LUID.
    Hardware(i64),
    /// Microsoft's, on the processor. Only for tests: FFmpeg's x264 is better in every way.
    Software,
}

struct Device {
    device: ID3D11Device,
    /// The encoder uses it for as long as it lives.
    _manager: IMFDXGIDeviceManager,
}

/// An open encoder.
pub struct MftSession {
    // Declared in the order they have to go: the encoder, then its device, then the runtime.
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    device: Option<Device>,
    name: String,
    config: Config,
    input_id: u32,
    output_id: u32,
    provides_samples: bool,
    output_size: u32,
    /// Pictures the encoder has asked for and not been given.
    wanted: u32,
    /// Outputs announced and not fetched.
    ready: u32,
    drained: bool,
    /// The stream's parameter sets, for a keyframe that comes without them.
    header: Vec<u8>,
    /// Display positions handed in and not come out, oldest first.
    inside: VecDeque<u64>,
    force_idr: bool,
    _runtime: Runtime,
}

fn mf<T>(api: &str, r: windows::core::Result<T>) -> Result<T> {
    r.map_err(|e| Error::windows(api, e))
}

fn refused(api: &str, e: windows::core::Error) -> Error {
    match Error::windows(api, e) {
        Error::Unknown(m) => Error::Encoder(m),
        other => other,
    }
}

fn pair(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}

/// The encoders for `codec`, best first as Windows ranks them.
fn encoders(codec: Codec, backend: Backend) -> Result<Vec<(String, IMFActivate)>> {
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
    let (flags, attributes) = match backend {
        Backend::Software => (MFT_ENUM_FLAG_SYNCMFT, None),
        Backend::Hardware(luid) => {
            let mut a: Option<IMFAttributes> = None;
            // SAFETY: `a` is a valid out pointer; the blob is the eight bytes of a LUID.
            unsafe {
                mf("MFCreateAttributes", MFCreateAttributes(&mut a, 1))?;
                let a = a.as_ref().expect("filled in on success");
                let luid = split_luid(luid);
                let mut blob = [0u8; 8];
                blob[..4].copy_from_slice(&luid.LowPart.to_ne_bytes());
                blob[4..].copy_from_slice(&luid.HighPart.to_ne_bytes());
                mf("SetBlob", a.SetBlob(&MFT_ENUM_ADAPTER_LUID, &blob))?;
            }
            (MFT_ENUM_FLAG_HARDWARE, a)
        }
    };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: the out pointers are valid; the list is taken over by `probe::take_activates`.
    unsafe {
        mf(
            "MFTEnum2",
            MFTEnum2(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags | MFT_ENUM_FLAG_SORTANDFILTER,
                None,
                Some(&output),
                attributes.as_ref(),
                &mut list,
                &mut count,
            ),
        )?;
        Ok(probe::take_activates(list, count)
            .into_iter()
            .map(|a| (probe::friendly_name(&a), a))
            .collect())
    }
}

fn subtype(codec: Codec) -> GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
    }
}

fn split_luid(luid: i64) -> LUID {
    LUID {
        LowPart: luid as u32,
        HighPart: (luid >> 32) as i32,
    }
}

fn open_device(luid: i64) -> Result<Device> {
    // SAFETY: plain creation calls with valid out pointers.
    unsafe {
        let factory: IDXGIFactory4 = mf("CreateDXGIFactory1", CreateDXGIFactory1())?;
        let adapter: IDXGIAdapter = mf(
            "EnumAdapterByLuid",
            factory.EnumAdapterByLuid(split_luid(luid)),
        )?;
        let mut device = None;
        mf(
            "D3D11CreateDevice",
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            ),
        )?;
        manage(device.expect("filled in on success"))
    }
}

/// Lets an encoder share `device`. Its lock is turned on: the encoder uses it from its own threads.
fn manage(device: ID3D11Device) -> Result<Device> {
    // SAFETY: `device` is live; the manager keeps its own reference.
    unsafe {
        let lock: ID3D11Multithread = mf("ID3D11Multithread", device.cast())?;
        let _ = lock.SetMultithreadProtected(true);
        let (mut token, mut manager) = (0u32, None);
        mf(
            "MFCreateDXGIDeviceManager",
            MFCreateDXGIDeviceManager(&mut token, &mut manager),
        )?;
        let manager: IMFDXGIDeviceManager = manager.expect("filled in on success");
        mf("ResetDevice", manager.ResetDevice(&device, token))?;
        Ok(Device {
            device,
            _manager: manager,
        })
    }
}

impl MftSession {
    /// Opens the encoder for `config` on a device of its own.
    pub fn open(config: Config, backend: Backend) -> Result<Self> {
        Self::open_on(config, backend, None)
    }

    /// Opens the encoder for `config`. With `device`, pictures on that device need no copy; it has to
    /// be on the graphics card `backend` names.
    pub fn open_on(config: Config, backend: Backend, device: Option<ID3D11Device>) -> Result<Self> {
        if config.input != config.output {
            return Err(Error::Encoder(format!(
                "the picture has to come at the size it is encoded at: {:?} is not {:?}",
                config.input, config.output
            )));
        }
        let (w, h) = config.output;
        if w == 0 || h == 0 || w % 2 != 0 || h % 2 != 0 || config.fps == 0 {
            return Err(Error::Encoder(format!(
                "{w}x{h} at {} fps can't be encoded",
                config.fps
            )));
        }
        let runtime = Runtime::start()?;
        let found = encoders(config.codec, backend)?;
        if found.is_empty() {
            return Err(Error::Encoder(format!(
                "Windows offers no {:?} encoder here ({backend:?})",
                config.codec
            )));
        }
        let device = match (backend, device) {
            (Backend::Software, _) => None,
            (Backend::Hardware(_), Some(d)) => Some(manage(d)?),
            (Backend::Hardware(luid), None) => Some(open_device(luid)?),
        };
        let mut last = None;
        for (name, activate) in found {
            match Self::set_up(&activate, &name, &config, device.as_ref()) {
                Ok(ready) => {
                    let Opened {
                        transform,
                        events,
                        codec,
                        input_id,
                        output_id,
                        info,
                    } = ready;
                    let given = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
                    let mut session = Self {
                        transform,
                        events,
                        codec,
                        device,
                        name,
                        config,
                        input_id,
                        output_id,
                        provides_samples: info.dwFlags & given as u32 != 0,
                        output_size: info.cbSize,
                        wanted: 0,
                        ready: 0,
                        drained: false,
                        header: Vec::new(),
                        inside: VecDeque::new(),
                        force_idr: false,
                        _runtime: runtime,
                    };
                    session.read_header();
                    return Ok(session);
                }
                Err(e) => {
                    log::info!("encoder {name}: {e}");
                    last = Some(e);
                }
            }
        }
        Err(last.expect("the list was not empty"))
    }

    fn set_up(
        activate: &IMFActivate,
        name: &str,
        config: &Config,
        device: Option<&Device>,
    ) -> Result<Opened> {
        // SAFETY: every interface is live for the calls made on it; every pointer handed over points
        // to a value that outlives its call.
        unsafe {
            let transform: IMFTransform = mf("ActivateObject", activate.ActivateObject())?;
            let attributes = transform.GetAttributes().ok();
            let is_async = attributes
                .as_ref()
                .is_some_and(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0);
            if let Some(a) = &attributes {
                if is_async {
                    mf("unlocking", a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1))?;
                }
                // Out as soon as it is in: nothing here waits for later pictures.
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let events = match is_async {
                true => Some(mf("IMFMediaEventGenerator", transform.cast())?),
                false => None,
            };
            if let Some(d) = device {
                transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, d._manager.as_raw() as usize)
                    .map_err(|e| refused("MFT_MESSAGE_SET_D3D_MANAGER", e))?;
            }
            let codec: Option<ICodecAPI> = transform.cast().ok();
            if let Some(c) = &codec {
                rate_control(c, config)?;
            } else {
                log::warn!("encoder {name}: takes no settings; its own rate control is used");
            }
            // Encoders with fixed streams don't implement this, and theirs are 0.
            let (mut ins, mut outs) = ([0u32], [0u32]);
            let _ = transform.GetStreamIDs(&mut ins, &mut outs);
            let (input_id, output_id) = (ins[0], outs[0]);
            // The output type first: an encoder decides from it what it can take.
            let out = output_type(config)?;
            transform
                .SetOutputType(output_id, &out, 0)
                .map_err(|e| refused("SetOutputType", e))?;
            let input = input_type(config)?;
            transform
                .SetInputType(input_id, &input, 0)
                .map_err(|e| refused("SetInputType", e))?;
            let info = mf(
                "GetOutputStreamInfo",
                transform.GetOutputStreamInfo(output_id),
            )?;
            mf(
                "BEGIN_STREAMING",
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0),
            )?;
            mf(
                "START_OF_STREAM",
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0),
            )?;
            Ok(Opened {
                transform,
                events,
                codec,
                input_id,
                output_id,
                info,
            })
        }
    }

    /// What Windows calls this encoder.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The device its textures have to be on. None for the software encoder.
    pub fn device(&self) -> Option<&ID3D11Device> {
        self.device.as_ref().map(|d| &d.device)
    }

    /// The next picture starts a new group: a player can join there.
    pub fn request_idr(&mut self) {
        self.force_idr = true;
    }

    /// Whether [`Self::submit`] would take a picture now.
    pub fn accepts(&mut self) -> Result<bool> {
        self.listen()?;
        Ok(self.events.is_none() || self.wanted > 0)
    }

    /// Hands over the picture shown at `pts`. Err when [`Self::accepts`] is false.
    pub fn submit(&mut self, picture: &Picture, pts: u64) -> Result<()> {
        if !self.accepts()? {
            return Err(Error::Encoder(
                "the encoder is not ready for a picture".into(),
            ));
        }
        let sample = self.sample(picture, pts)?;
        if std::mem::take(&mut self.force_idr) {
            if let Some(c) = &self.codec {
                set(c, &CODECAPI_AVEncVideoForceKeyFrame, VARIANT::from(1u32))
                    .map_err(|e| refused("a forced keyframe", e))?;
            }
        }
        // SAFETY: `sample` is live, and the encoder takes its own reference.
        unsafe { self.transform.ProcessInput(self.input_id, &sample, 0) }
            .map_err(|e| refused("ProcessInput", e))?;
        self.wanted = self.wanted.saturating_sub(1);
        self.inside.push_back(pts);
        Ok(())
    }

    /// How many pictures went in and have not come out.
    pub fn pending(&self) -> usize {
        self.inside.len()
    }

    /// The next compressed picture, or `None` when there is none yet.
    pub fn poll(&mut self) -> Result<Option<OwnedPacket>> {
        self.listen()?;
        if self.events.is_some() && self.ready == 0 {
            return Ok(None);
        }
        // A change of format is announced once and then fetched again.
        for _ in 0..4 {
            match self.fetch()? {
                Fetched::Packet(p) => return Ok(Some(p)),
                Fetched::Nothing => return Ok(None),
                Fetched::Again => {}
            }
        }
        Ok(None)
    }

    /// Ends the stream and hands what is left to `each`. Err when the encoder didn't finish in time.
    pub fn finish(&mut self, mut each: impl FnMut(OwnedPacket)) -> Result<()> {
        // SAFETY: messages without a pointer.
        unsafe {
            let t = &self.transform;
            mf(
                "END_OF_STREAM",
                t.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0),
            )?;
            mf("DRAIN", t.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0))?;
        }
        let until = Instant::now() + DRAIN;
        loop {
            match self.poll()? {
                Some(p) => each(p),
                // The software encoder has no more; a card says so itself.
                None if self.events.is_none() || self.drained => break,
                None if Instant::now() > until => {
                    return Err(Error::Device(format!(
                        "{} did not finish in {} s",
                        self.name,
                        DRAIN.as_secs()
                    )))
                }
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        Ok(())
    }

    /// Counts what the encoder has said since last time.
    fn listen(&mut self) -> Result<()> {
        let Some(events) = &self.events else {
            return Ok(());
        };
        loop {
            // SAFETY: `events` is live; NO_WAIT returns at once.
            let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(Error::windows("GetEvent", e)),
            };
            // SAFETY: `event` is live.
            let (kind, status) = unsafe { (event.GetType(), event.GetStatus()) };
            if let Ok(status) = status {
                status.ok().map_err(|e| Error::windows("the encoder", e))?;
            }
            #[allow(non_upper_case_globals)] // Windows' own names
            match MF_EVENT_TYPE(mf("GetType", kind)? as i32) {
                METransformNeedInput => self.wanted += 1,
                METransformHaveOutput => self.ready += 1,
                METransformDrainComplete => self.drained = true,
                _ => {}
            }
        }
    }

    fn sample(&self, picture: &Picture, pts: u64) -> Result<IMFSample> {
        let fps = self.config.fps;
        // SAFETY: the buffer is locked for the copy and is at least `bytes.len()` long; every
        // interface is live.
        unsafe {
            let buffer = match picture {
                Picture::Nv12(bytes) => {
                    let (w, h) = self.config.input;
                    let len = (w * h * 3 / 2) as usize;
                    if bytes.len() != len {
                        return Err(Error::Encoder(format!(
                            "an NV12 picture of {w}x{h} has {len} bytes, not {}",
                            bytes.len()
                        )));
                    }
                    match &self.device {
                        Some(d) => surface(&upload(&d.device, bytes, w, h)?, 0)?,
                        None => {
                            let b = mf("MFCreateMemoryBuffer", MFCreateMemoryBuffer(len as u32))?;
                            let mut at = std::ptr::null_mut();
                            mf("Lock", b.Lock(&mut at, None, None))?;
                            std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, len);
                            mf("Unlock", b.Unlock())?;
                            mf("SetCurrentLength", b.SetCurrentLength(len as u32))?;
                            b
                        }
                    }
                }
                Picture::Texture(texture, index) => surface(texture, *index)?,
            };
            let sample = mf("MFCreateSample", MFCreateSample())?;
            mf("AddBuffer", sample.AddBuffer(&buffer))?;
            let at = pts_frames_to_100ns(pts, fps);
            mf("SetSampleTime", sample.SetSampleTime(at))?;
            let long = pts_frames_to_100ns(pts + 1, fps) - at;
            mf("SetSampleDuration", sample.SetSampleDuration(long))?;
            Ok(sample)
        }
    }

    fn fetch(&mut self) -> Result<Fetched> {
        // SAFETY: `out` lives for the call, and both of its interfaces are taken back and released
        // whatever the call said.
        unsafe {
            let own = match self.provides_samples {
                true => None,
                false => {
                    let s = mf("MFCreateSample", MFCreateSample())?;
                    let room = self
                        .output_size
                        .max(self.config.input.0 * self.config.input.1);
                    let b = mf("MFCreateMemoryBuffer", MFCreateMemoryBuffer(room))?;
                    mf("AddBuffer", s.AddBuffer(&b))?;
                    Some(s)
                }
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.output_id,
                pSample: ManuallyDrop::new(own),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0;
            let result = self.transform.ProcessOutput(0, &mut out, &mut status);
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            drop(ManuallyDrop::take(&mut out[0].pEvents));
            match result {
                Ok(()) => {
                    self.ready = self.ready.saturating_sub(1);
                    let Some(sample) = sample else {
                        return Ok(Fetched::Nothing);
                    };
                    self.packet(&sample).map(Fetched::Packet)
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Fetched::Nothing),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let next = mf(
                        "GetOutputAvailableType",
                        self.transform.GetOutputAvailableType(self.output_id, 0),
                    )?;
                    self.transform
                        .SetOutputType(self.output_id, &next, 0)
                        .map_err(|e| refused("SetOutputType", e))?;
                    self.read_header();
                    // The output it announced is still to come, with an announcement of its own.
                    self.ready = self.ready.saturating_sub(1);
                    Ok(match self.events.is_some() && self.ready == 0 {
                        true => Fetched::Nothing,
                        false => Fetched::Again,
                    })
                }
                Err(e) => Err(Error::windows("ProcessOutput", e)),
            }
        }
    }

    fn packet(&mut self, sample: &IMFSample) -> Result<OwnedPacket> {
        // SAFETY: the buffer is locked while its bytes are copied out.
        let (mut data, keyframe, time) = unsafe {
            let buffer = mf(
                "ConvertToContiguousBuffer",
                sample.ConvertToContiguousBuffer(),
            )?;
            let (mut at, mut len) = (std::ptr::null_mut(), 0u32);
            mf("Lock", buffer.Lock(&mut at, None, Some(&mut len)))?;
            let data = std::slice::from_raw_parts(at, len as usize).to_vec();
            mf("Unlock", buffer.Unlock())?;
            let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            (data, key, sample.GetSampleTime().ok())
        };
        // Encoders keep the time they were given, to the 100 ns; the oldest picture inside stands in
        // where one does not say.
        let pts = time
            .map(|t| crate::pts_100ns_to_frames(t, self.config.fps))
            .filter(|p| self.inside.contains(p))
            .or_else(|| self.inside.front().copied())
            .unwrap_or(0);
        self.inside.retain(|p| *p != pts);
        if self.header.is_empty() {
            self.read_header();
        }
        if keyframe && !crate::has_parameter_sets(self.config.codec, &data) {
            let mut whole = self.header.clone();
            whole.append(&mut data);
            data = whole;
        }
        Ok(OwnedPacket {
            data,
            pts,
            // No picture refers to a later one (see `rate_control`), so the order out is the order
            // shown.
            dts: pts as i64,
            keyframe,
        })
    }

    fn read_header(&mut self) {
        // SAFETY: the slice is exactly as long as the encoder said the blob is.
        unsafe {
            let Ok(t) = self.transform.GetOutputCurrentType(self.output_id) else {
                return;
            };
            let Ok(len) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else {
                return;
            };
            let mut header = vec![0u8; len as usize];
            if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut header, None)
                .is_ok()
            {
                self.header = header;
            }
        }
    }
}

impl Drop for MftSession {
    fn drop(&mut self) {
        // SAFETY: the encoder is live. A card's encoder holds its device until it is shut down.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.transform.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

struct Opened {
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    input_id: u32,
    output_id: u32,
    info: MFT_OUTPUT_STREAM_INFO,
}

enum Fetched {
    Packet(OwnedPacket),
    Nothing,
    Again,
}

fn surface(texture: &ID3D11Texture2D, index: u32) -> Result<IMFMediaBuffer> {
    // SAFETY: the texture is live and the buffer keeps its own reference.
    unsafe {
        let b = mf(
            "MFCreateDXGISurfaceBuffer",
            MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, texture, index, false),
        )?;
        let two: IMF2DBuffer = mf("IMF2DBuffer", b.cast())?;
        let len = mf("GetContiguousLength", two.GetContiguousLength())?;
        mf("SetCurrentLength", b.SetCurrentLength(len))?;
        Ok(b)
    }
}

/// Puts a picture from memory on the graphics card.
fn upload(device: &ID3D11Device, nv12: &[u8], w: u32, h: u32) -> Result<ID3D11Texture2D> {
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: nv12.as_ptr().cast(),
        SysMemPitch: w,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: NV12 at this size reads w * h * 3 / 2 bytes, which the caller checked.
    unsafe {
        mf(
            "CreateTexture2D",
            device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)),
        )?;
    }
    Ok(texture.expect("filled in on success"))
}

fn output_type(config: &Config) -> Result<IMFMediaType> {
    let kbps = match config.rate {
        Rate::Cbr(k) | Rate::Vbr(k) => k,
        // Quality decides, but the type has to name a rate.
        Rate::Quality(_) => 20_000,
    };
    let profile = match config.codec {
        Codec::H264 => eAVEncH264VProfile_High.0,
        Codec::Hevc => eAVEncH265VProfile_Main_420_8.0,
    };
    let t = video_type(config, &subtype(config.codec))?;
    // SAFETY: plain attribute setters on a live object.
    unsafe {
        mf(
            "bit rate",
            t.SetUINT32(&MF_MT_AVG_BITRATE, kbps.saturating_mul(1000)),
        )?;
        mf("profile", t.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32))?;
    }
    Ok(t)
}

fn input_type(config: &Config) -> Result<IMFMediaType> {
    video_type(config, &MFVideoFormat_NV12)
}

fn video_type(config: &Config, subtype: &GUID) -> Result<IMFMediaType> {
    let (w, h) = config.output;
    // SAFETY: plain attribute setters on a live object.
    unsafe {
        let t = mf("MFCreateMediaType", MFCreateMediaType())?;
        mf("type", t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video))?;
        mf("format", t.SetGUID(&MF_MT_SUBTYPE, subtype))?;
        mf("size", t.SetUINT64(&MF_MT_FRAME_SIZE, pair(w, h)))?;
        mf("rate", t.SetUINT64(&MF_MT_FRAME_RATE, pair(config.fps, 1)))?;
        mf("aspect", t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1)))?;
        let progressive = MFVideoInterlace_Progressive.0 as u32;
        mf(
            "interlacing",
            t.SetUINT32(&MF_MT_INTERLACE_MODE, progressive),
        )?;
        // The colours the compositor converts to: Rec. 709, limited range.
        for (key, value) in [
            (&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0),
            (&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
            (&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0),
            (&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
        ] {
            mf("colours", t.SetUINT32(key, value as u32))?;
        }
        Ok(t)
    }
}

fn set(codec: &ICodecAPI, key: &GUID, value: VARIANT) -> windows::core::Result<()> {
    // SAFETY: both live for the call, which copies the value.
    unsafe { codec.SetValue(key, &value) }
}

/// The settings that decide size and quality. One the encoder doesn't have is an error where the
/// person chose it, and a line in the log where the app did.
fn rate_control(codec: &ICodecAPI, config: &Config) -> Result<()> {
    let must = |what: &str, key: &GUID, value: VARIANT| {
        set(codec, key, value).map_err(|e| refused(what, e))
    };
    let wish = |what: &str, key: &GUID, value: VARIANT| {
        if let Err(e) = set(codec, key, value) {
            log::info!("the encoder has no setting for {what}: {e}");
        }
    };
    let mode = match config.rate {
        Rate::Cbr(_) => eAVEncCommonRateControlMode_CBR,
        Rate::Vbr(_) => eAVEncCommonRateControlMode_PeakConstrainedVBR,
        Rate::Quality(_) => eAVEncCommonRateControlMode_Quality,
    };
    must(
        "the kind of rate control",
        &CODECAPI_AVEncCommonRateControlMode,
        VARIANT::from(mode.0 as u32),
    )?;
    match config.rate {
        Rate::Cbr(k) => must(
            "the bit rate",
            &CODECAPI_AVEncCommonMeanBitRate,
            VARIANT::from(k.saturating_mul(1000)),
        )?,
        Rate::Vbr(k) => {
            let bits = k.saturating_mul(1000);
            must(
                "the bit rate",
                &CODECAPI_AVEncCommonMeanBitRate,
                VARIANT::from(bits),
            )?;
            wish(
                "a peak",
                &CODECAPI_AVEncCommonMaxBitRate,
                VARIANT::from(bits.saturating_add(bits / 2)),
            );
        }
        Rate::Quality(q) => must(
            "the quality",
            &CODECAPI_AVEncCommonQuality,
            VARIANT::from(u32::from(q.clamp(1, 100))),
        )?,
    }
    let gop = config.keyframe_interval_frames.max(1);
    must(
        "the distance between keyframes",
        &CODECAPI_AVEncMPVGOPSize,
        VARIANT::from(gop),
    )?;
    wish(
        "no pictures out of order",
        &CODECAPI_AVEncMPVDefaultBPictureCount,
        VARIANT::from(0u32),
    );
    wish(
        "speed against quality",
        &CODECAPI_AVEncCommonQualityVsSpeed,
        VARIANT::from(u32::from(config.preset.min(100))),
    );
    wish("low delay", &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
    Ok(())
}
