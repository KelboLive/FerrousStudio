//! Per-application audio via WASAPI process loopback (Windows 10 2004+),
//! the same mechanism as OBS's "Application Audio Capture".

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use ferrous_core::VideoFrame;
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WaveFormat};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, SetEvent, WaitForMultipleObjects, INFINITE, PROCESS_SYNCHRONIZE,
};
use windows_capture::window::Window;

use crate::{AudioSink, Source};

fn pid_for(process: &str) -> Option<u32> {
    let want = process.to_ascii_lowercase();
    Window::enumerate().ok()?.into_iter().find_map(|w| {
        let name = crate::wgc::process_name_of(&w)?.to_ascii_lowercase();
        (name == want).then(|| w.process_id().ok()).flatten()
    })
}

/// Manual stop signal for the capture thread.
///
/// The WASAPI event only wakes the thread when a packet is ready, so a silent
/// app (or one that isn't playing anything) can leave it asleep indefinitely.
/// Waiting on both handles lets it sleep for as long as there's nothing to do
/// and still stop the instant the source is dropped.
struct StopEvent(HANDLE);

// SAFETY: a Win32 event is a thread-safe kernel object. This struct owns the
// handle, and it's only passed to SetEvent/CloseHandle.
unsafe impl Send for StopEvent {}
unsafe impl Sync for StopEvent {}

impl StopEvent {
    fn new() -> anyhow::Result<Self> {
        // SAFETY: plain Win32 call; the returned handle is owned by `Self`.
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null())? };
        Ok(Self(handle))
    }

    fn handle(&self) -> HANDLE {
        self.0
    }

    fn set(&self) {
        // SAFETY: the handle is valid until this struct is dropped.
        let _ = unsafe { SetEvent(self.0) };
    }
}

impl Drop for StopEvent {
    fn drop(&mut self) {
        // SAFETY: the handle was created by `new` and is closed exactly once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Captures one running program's audio.
pub struct AppAudioSource {
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    stop_event: StopEvent,
    thread: Option<JoinHandle<()>>,
}

impl AppAudioSource {
    /// Starts capturing the audio of the named running program.
    pub fn start(process: &str, sink: AudioSink) -> anyhow::Result<Self> {
        let pid = pid_for(process).ok_or_else(|| anyhow::anyhow!("\"{process}\" isn't running"))?;
        Self::start_pid(pid, sink)
    }

    /// Captures the audio of process `pid` and the programs it started.
    pub fn start_pid(pid: u32, sink: AudioSink) -> anyhow::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let stop_event = StopEvent::new()?;
        // The handle stays owned by `stop_event`; only its value is sent across.
        let stop_handle = stop_event.handle().0 as usize;
        let (s2, a2) = (stop.clone(), alive.clone());
        let thread = std::thread::Builder::new()
            .name("app-audio".into())
            .spawn(move || {
                if let Err(e) = capture(pid, sink, &s2, stop_handle) {
                    log::warn!("application audio: {e}");
                }
                a2.store(false, Ordering::Relaxed);
            })?;
        Ok(Self {
            stop,
            alive,
            stop_event,
            thread: Some(thread),
        })
    }
}

fn capture(
    pid: u32,
    sink: AudioSink,
    stop: &AtomicBool,
    stop_handle: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let _ = wasapi::initialize_mta();
    // 48 kHz stereo float: exactly what the mixer wants, converted by Windows.
    let format = WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None);
    let mut client = AudioClient::new_application_loopback_client(pid, true)?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: 0,
    };
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    // Reused for the life of the thread: one packet is at most the WASAPI
    // buffer, so the steady state does no allocation at all.
    let buffer_frames = client.get_buffer_size()? as usize;
    let mut bytes = Vec::with_capacity(buffer_frames * 8);
    let mut samples = Vec::with_capacity(buffer_frames * 2);
    // A program that closes just stops making sound: nothing signals the capture, which would wait for
    // it for ever and miss the program when it is started again. So its end is waited for as well.
    // SAFETY: plain call; the guard closes the handle.
    let program = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }
        .ok()
        .map(StopEvent);
    let mut handles = vec![event.as_handle(), HANDLE(stop_handle as *mut _)];
    handles.extend(program.as_ref().map(StopEvent::handle));
    client.start_stream()?;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // One event can cover several packets; drain them all so a busy app
        // doesn't build a backlog (and a silent one doesn't leave stale data).
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let Some(frames) = capture.get_next_packet_size()? else {
                break;
            };
            if frames == 0 {
                break;
            }
            bytes.resize(frames as usize * 8, 0);
            let (read, info) = capture.read_from_device(&mut bytes)?;
            let n = read as usize * 2;
            if n == 0 {
                break;
            }
            // A packet flagged silent is still sent as zeros: the mixer wants a
            // continuous 48 kHz stream, but it doesn't need the samples decoded.
            samples_from_packet(&bytes[..n * 4], info.flags.silent, &mut samples);
            sink(&samples);
        }
        // With both handles it can block forever when the app is silent rather
        // than polling a timeout; dropping the source wakes it immediately.
        // SAFETY: both handles are live for the duration of the call; the second
        // one is owned by the source and outlives this thread (it joins in Drop).
        let r = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
        if r.0 != WAIT_OBJECT_0.0 {
            break;
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Decodes one packet of 32-bit float samples into `out`.
///
/// Silent packets become the same number of zeros so callers still forward a
/// continuous stream; the size is taken from the packet, so no frame is lost.
fn samples_from_packet(packet: &[u8], silent: bool, out: &mut Vec<f32>) {
    out.clear();
    let n = packet.len() / 4;
    if silent {
        out.resize(n, 0.0);
        return;
    }
    out.extend(
        packet
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b)),
    );
}

impl Source for AppAudioSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        None // audio only
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

impl Drop for AppAudioSource {
    fn drop(&mut self) {
        // Set the flag first so a thread that just checked it still sees it
        // before it waits; the event covers a thread already in the wait.
        self.stop.store(true, Ordering::Relaxed);
        self.stop_event.set();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::samples_from_packet;

    fn packet(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn decodes_every_complete_sample() {
        let src = [1.0f32, -0.5, 0.0, 0.25];
        let mut out = Vec::new();
        samples_from_packet(&packet(&src), false, &mut out);
        assert_eq!(out, src);
    }

    #[test]
    fn silent_packet_keeps_its_length_and_zeroes_stale_samples() {
        let mut out = Vec::new();
        samples_from_packet(&packet(&[1.0, 2.0, 3.0, 4.0]), false, &mut out);
        samples_from_packet(&packet(&[0.0; 6]), true, &mut out);
        assert_eq!(out, [0.0; 6]);
    }

    #[test]
    fn packet_sample_count_rounds_down_to_whole_samples() {
        // Every packet is whole 8-byte frames; this guards the sample count
        // against a size that isn't a multiple of 4 bytes.
        let mut out = Vec::new();
        samples_from_packet(&[0u8; 8 + 2], true, &mut out);
        assert_eq!(out.len(), 2);
    }
}
