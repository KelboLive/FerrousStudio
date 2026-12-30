//! [`Encoder`]: a session on a thread of its own, so the thread that draws never waits for it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

use crate::{Backend, Config, Error, MftSession, Picture, Result, Sink};

/// Pictures that may wait for the encoder. More would only be delay.
const WAITING: usize = 4;
/// How long [`Encoder::stop`] waits. More than the session's own limit for finishing.
const STOP: Duration = Duration::from_secs(5);

enum Message {
    /// A picture, when it is shown, and whether it has to start a new group.
    Picture(Picture, u64, bool),
    Stop,
}

/// Compresses pictures on a thread of its own.
pub struct Encoder {
    to: Sender<Message>,
    done: Receiver<()>,
    thread: Option<JoinHandle<()>>,
    idr: AtomicBool,
    failure: Arc<Mutex<Option<String>>>,
    name: String,
    device: Option<Device>,
}

struct Device(ID3D11Device);
// SAFETY: a D3D11 device may be used from any thread; the session turned on its lock.
unsafe impl Send for Device {}

impl Encoder {
    /// Opens the encoder and starts its thread. `sink` is called on that thread.
    pub fn open(
        config: Config,
        backend: Backend,
        device: Option<ID3D11Device>,
        sink: Sink,
    ) -> Result<Self> {
        let (to, from) = crossbeam_channel::bounded(WAITING);
        let (opened, open) = crossbeam_channel::bounded(1);
        let (finished, done) = crossbeam_channel::bounded::<()>(1);
        let failure = Arc::<Mutex<Option<String>>>::default();
        let device = device.map(Device);
        let thread = {
            let failure = failure.clone();
            std::thread::Builder::new()
                .name("mf-encode".into())
                .spawn(move || {
                    let device = device;
                    // Dropped last, so `done` means the session is gone too.
                    let _finished = finished;
                    let session = MftSession::open_on(config, backend, device.map(|d| d.0));
                    let mut session = match session {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = opened.send(Err(e));
                            return;
                        }
                    };
                    let about = (
                        session.name().to_string(),
                        session.device().cloned().map(Device),
                    );
                    if opened.send(Ok(about)).is_err() {
                        return;
                    }
                    if let Err(e) = run(&mut session, &from, sink) {
                        log::warn!("encoder {}: {e}", session.name());
                        *failure.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(e.to_string());
                    }
                })
                .map_err(|e| Error::Unknown(format!("starting the encoder's thread: {e}")))?
        };
        let (name, device) = open
            .recv()
            .map_err(|_| Error::Unknown("the encoder's thread ended".into()))??;
        Ok(Self {
            to,
            done,
            thread: Some(thread),
            idr: AtomicBool::new(false),
            failure,
            name,
            device,
        })
    }

    /// What Windows calls this encoder.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The device its textures have to be on.
    pub fn device(&self) -> Option<&ID3D11Device> {
        self.device.as_ref().map(|d| &d.0)
    }

    /// Hands over the picture shown at `pts`, without waiting. False when the encoder is behind and
    /// the picture was not taken.
    pub fn submit(&self, picture: Picture, pts: u64) -> Result<bool> {
        // The request goes with its picture: older ones may still be waiting in front of it.
        let idr = self.idr.swap(false, Ordering::Relaxed);
        match self.to.try_send(Message::Picture(picture, pts, idr)) {
            Ok(()) => Ok(true),
            Err(TrySendError::Full(_)) => {
                if idr {
                    self.request_idr();
                }
                Ok(false)
            }
            Err(TrySendError::Disconnected(_)) => Err(self.why()),
        }
    }

    /// The next picture handed over starts a new group.
    pub fn request_idr(&self) {
        self.idr.store(true, Ordering::Relaxed);
    }

    /// Finishes the stream. Every packet has been to the sink when this returns `Ok`.
    pub fn stop(mut self) -> Result<()> {
        self.end()?;
        let failure = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        failure.clone().map_or(Ok(()), |m| Err(Error::Device(m)))
    }

    fn why(&self) -> Error {
        let failure = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        Error::Device(
            failure
                .clone()
                .unwrap_or_else(|| "the encoder has stopped".into()),
        )
    }

    fn end(&mut self) -> Result<()> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let _ = self.to.send_timeout(Message::Stop, STOP);
        // Nothing is ever sent: the channel closes when the thread is through.
        if let Err(RecvTimeoutError::Timeout) = self.done.recv_timeout(STOP) {
            // Stuck in the driver. Waiting for it would only hang the caller as well.
            return Err(Error::Device(format!("{} did not stop", self.name)));
        }
        // A thread that panicked on its way out must not read as a clean stop: surface it. The
        // payload is `Box<dyn Any + Send>`; recover its message when it is a string.
        if let Err(payload) = thread.join() {
            let detail = payload
                .downcast_ref::<&str>()
                .copied()
                .map(str::to_string)
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no message".into());
            return Err(Error::Unknown(format!("{} panicked: {detail}", self.name)));
        }
        Ok(())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if let Err(e) = self.end() {
            log::warn!("{e}");
        }
    }
}

fn run(session: &mut MftSession, from: &Receiver<Message>, mut sink: Sink) -> Result<()> {
    let mut waiting: VecDeque<(Picture, u64, bool)> = VecDeque::new();
    let mut stopping: Option<Instant> = None;
    loop {
        while let Some(p) = session.poll()? {
            if !sink(p.as_packet()) {
                return Ok(());
            }
        }
        if !waiting.is_empty() && session.accepts()? {
            let (picture, pts, idr) = waiting.pop_front().expect("checked above");
            if idr {
                session.request_idr();
            }
            session.submit(&picture, pts)?;
            continue;
        }
        if let Some(until) = stopping {
            if waiting.is_empty() {
                break;
            }
            if Instant::now() > until {
                return Err(Error::Device("the encoder stopped taking pictures".into()));
            }
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        // Something is on its way out, or waits to go in: look again soon. Otherwise only a picture
        // changes anything.
        let busy = session.pending() > 0 || !waiting.is_empty();
        if waiting.len() >= WAITING {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let nap = Duration::from_millis(if busy { 1 } else { 100 });
        match from.recv_timeout(nap) {
            Ok(Message::Picture(p, pts, idr)) => waiting.push_back((p, pts, idr)),
            Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => {
                stopping = Some(Instant::now() + Duration::from_secs(2));
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    let mut open = true;
    session.finish(|p| open = open && sink(p.as_packet()))
}
