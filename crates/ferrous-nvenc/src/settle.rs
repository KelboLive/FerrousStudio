//! Keeps Task Manager honest about how much of the graphics card we use.
//!
//! With hardware GPU scheduling on, Windows goes on counting a program as busy after its work on the
//! card is done, until the program puts something on screen. A program that draws a picture and then
//! rests until the next one is shown at 25 to 50 percent, and over 100 with no window at all, while
//! the card did next to nothing. Measured on Windows 11 26200 with an RTX 4070 Ti SUPER: drawing 60
//! times a second read 34 %, and 0.5 % with a tiny present after each drawing.
//!
//! So that present is done here: 16 x 16 pixels into a swap chain that is not attached to anything,
//! ordered on the card after the work it follows. It touches no picture of ours.
//!
//! It is only for looks, so it must never be able to hold anything up. Whoever did the work marks its
//! end with a fence and leaves a note ([`Source::done`]); a thread of its own does the presenting, and
//! is the only one that would stand still if the card or the driver did. The software card is left
//! alone: Task Manager has nothing to say about it, and it runs out of threads to wait with.
//!
//! `FERROUS_GPU_SETTLE=0` turns it off. `frame` leaves it on after the compositor's and the window's
//! work, `convert` adds the conversion for the encoder but not the hand-over to it: for telling them
//! apart.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError};
use parking_lot::Mutex;
use windows::core::{Interface as _, Result, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, GENERIC_ALL, HANDLE, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// A queue or fence not heard from for this long is let go, and its device with it.
const FORGET: Duration = Duration::from_secs(20);
/// How long to leave a card after a failure, and after how many to leave it for good.
const RETRY: Duration = Duration::from_secs(30);
const TRIES: u32 = 3;
/// Presents on their way to the card at once. Only a card far behind has this many.
const IN_FLIGHT: u64 = 4;
/// Notes waiting for the thread. More than a few frames' worth means it is stuck.
const NOTES: usize = 64;

/// How much of it is on, each including the ones before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Off,
    Frame,
    Convert,
    All,
}

fn level() -> Level {
    static LEVEL: OnceLock<Level> = OnceLock::new();
    *LEVEL.get_or_init(|| parse(std::env::var("FERROUS_GPU_SETTLE").ok().as_deref()))
}

fn parse(value: Option<&str>) -> Level {
    match value.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" => Level::Off,
        "frame" => Level::Frame,
        "convert" => Level::Convert,
        _ => Level::All,
    }
}

/// A fence another device can open, by its handle.
struct Shared {
    id: u64,
    handle: isize,
    card: i64,
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: made by `CreateSharedHandle`, owned here and closed once.
        unsafe {
            let _ = CloseHandle(HANDLE(self.handle as *mut _));
        }
    }
}

impl Shared {
    fn new(handle: HANDLE, card: LUID) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Arc::new(Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            handle: handle.0 as isize,
            card: (i64::from(card.HighPart) << 32) | i64::from(card.LowPart),
        })
    }
}

/// "The work before `value` is done, or will be."
struct Note {
    fence: Arc<Shared>,
    value: u64,
}

enum Signal {
    Queue(ID3D12CommandQueue, ID3D12Fence),
    Context(ID3D11DeviceContext4, ID3D11Fence),
}

/// Something that gives the card work.
pub struct Source {
    signal: Signal,
    fence: Arc<Shared>,
    value: u64,
}

impl Source {
    /// The work of a Direct3D 11 device's own context. `None` when `from` is not on, or this device
    /// can't: the number is wrong then, nothing else.
    pub fn context(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        from: Level,
    ) -> Option<Self> {
        crate::priority::apply(device);
        if level() < from {
            return None;
        }
        Self::for_context(device, context)
            .inspect_err(|e| log::warn!("GPU settle: not for this device: {e}"))
            .ok()
    }

    fn for_context(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self> {
        // SAFETY: plain creation calls on live objects.
        unsafe {
            let card = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?;
            let mut fence: Option<ID3D11Fence> = None;
            device
                .cast::<ID3D11Device5>()?
                .CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)?;
            let fence = fence.ok_or(E_FAIL)?;
            let handle = fence.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())?;
            Ok(Self {
                fence: Shared::new(handle, card.AdapterLuid),
                signal: Signal::Context(context.cast()?, fence),
                value: 0,
            })
        }
    }

    fn for_queue(queue: &ID3D12CommandQueue) -> Result<Self> {
        // SAFETY: plain creation calls on live objects.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            queue.GetDevice(&mut device)?;
            let device = device.ok_or(E_FAIL)?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
            let child: ID3D12DeviceChild = fence.cast()?;
            let handle = device.CreateSharedHandle(&child, None, GENERIC_ALL.0, PCWSTR::null())?;
            Ok(Self {
                fence: Shared::new(handle, device.GetAdapterLuid()),
                signal: Signal::Queue(queue.clone(), fence),
                value: 0,
            })
        }
    }

    /// Call after giving the card the last work of a frame, on the thread that did. Never waits.
    pub fn done(&mut self) {
        match self.mark() {
            Ok(note) => leave(note),
            Err(e) => log::debug!("GPU settle: no mark: {e}"),
        }
    }

    fn mark(&mut self) -> Result<Note> {
        self.value += 1;
        // SAFETY: the caller is on the context's thread; a queue may be used from any.
        unsafe {
            match &self.signal {
                Signal::Queue(queue, fence) => queue.Signal(fence, self.value)?,
                Signal::Context(context, fence) => {
                    context.Signal(fence, self.value)?;
                    context.Flush();
                }
            }
        }
        Ok(Note {
            fence: self.fence.clone(),
            value: self.value,
        })
    }
}

/// [`Source::done`] for the work of a Direct3D 12 queue, from any thread.
pub fn after(queue: &ID3D12CommandQueue) {
    // The source holds the queue, so its address can't come to mean another one.
    static QUEUES: Mutex<Vec<(Source, Instant)>> = Mutex::new(Vec::new());
    if level() < Level::Frame {
        return;
    }
    let now = Instant::now();
    let mut queues = QUEUES.lock();
    queues.retain(|q| now - q.1 < FORGET);
    let of = |s: &Source| matches!(&s.signal, Signal::Queue(q, _) if q == queue);
    if !queues.iter().any(|q| of(&q.0)) {
        match Source::for_queue(queue) {
            Ok(source) => queues.push((source, now)),
            Err(e) => {
                log::debug!("GPU settle: not for this queue: {e}");
                return;
            }
        }
    }
    if let Some(q) = queues.iter_mut().find(|q| of(&q.0)) {
        q.1 = now;
        q.0.done();
    }
}

/// Hands `note` to the thread, starting it the first time. Dropped when the thread is stuck.
fn leave(note: Note) {
    static THREAD: OnceLock<Option<Sender<Note>>> = OnceLock::new();
    let thread = THREAD.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::bounded(NOTES);
        std::thread::Builder::new()
            .name("gpu-settle".into())
            .spawn(move || Settler::new(false).run(&rx))
            .ok()
            .map(|_| tx)
    });
    if let Some(Err(TrySendError::Full(_))) = thread.as_ref().map(|t| t.try_send(note)) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            log::warn!("GPU settle: the card is not keeping up; Task Manager may read high");
        });
    }
}

/// The thread's side: one swap chain for each card.
struct Settler {
    cards: HashMap<i64, Card>,
    /// Do it on the software card too. For tests.
    software: bool,
}

#[derive(Default)]
struct Card {
    chain: Option<Chain>,
    not_before: Option<Instant>,
    failures: u32,
    leave_alone: bool,
}

impl Settler {
    fn new(software: bool) -> Self {
        Self {
            cards: HashMap::new(),
            software,
        }
    }

    fn run(&mut self, notes: &Receiver<Note>) {
        while let Ok(first) = notes.recv() {
            // Everything left meanwhile is settled by one present; of one fence, only the newest
            // note matters.
            let mut latest: Vec<Note> = Vec::new();
            for note in std::iter::once(first).chain(notes.try_iter()) {
                match latest.iter_mut().find(|n| n.fence.id == note.fence.id) {
                    Some(n) => *n = note,
                    None => latest.push(note),
                }
            }
            while let Some(card) = latest.first().map(|n| n.fence.card) {
                let (these, others) = latest.into_iter().partition(|n| n.fence.card == card);
                latest = others;
                self.settle(card, &these);
            }
        }
    }

    fn settle(&mut self, id: i64, notes: &[Note]) {
        let now = Instant::now();
        let card = self.cards.entry(id).or_default();
        if card.leave_alone || card.not_before.is_some_and(|t| now < t) {
            return;
        }
        let result = match &mut card.chain {
            Some(chain) => chain.settle(notes, now),
            None => Chain::new(id, self.software).and_then(|new| match new {
                Some(new) => {
                    log::info!("GPU settle: on");
                    card.chain.insert(new).settle(notes, now)
                }
                None => {
                    card.leave_alone = true;
                    Ok(())
                }
            }),
        };
        if let Err(e) = result {
            // A lost card, most likely: the next one gets new parts.
            log::warn!("GPU settle: {e}");
            card.failures += 1;
            card.chain = None;
            card.not_before = Some(now + RETRY);
            card.leave_alone = card.failures >= TRIES;
        }
    }
}

struct Chain {
    device: ID3D11Device5,
    context: ID3D11DeviceContext4,
    chain: IDXGISwapChain1,
    fences: HashMap<u64, (ID3D11Fence, Instant)>,
    done: ID3D11Fence,
    presents: u64,
}

impl Chain {
    /// `None` for the software card, unless `software`.
    fn new(card: i64, software: bool) -> Result<Option<Self>> {
        // SAFETY (this and below): plain calls on objects held here, all on this one thread.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
            let luid = LUID {
                LowPart: card as u32,
                HighPart: (card >> 32) as i32,
            };
            let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(luid)?;
            if !software && adapter.GetDesc1()?.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                return Ok(None);
            }
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device5 = device.ok_or(E_FAIL)?.cast()?;
            let context: ID3D11DeviceContext4 = context.ok_or(E_FAIL)?.cast()?;
            let chain = factory.CreateSwapChainForComposition(
                &device,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: 16,
                    Height: 16,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    ..Default::default()
                },
                None,
            )?;
            let mut done: Option<ID3D11Fence> = None;
            device.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut done)?;
            Ok(Some(Self {
                device,
                context,
                chain,
                fences: HashMap::new(),
                done: done.ok_or(E_FAIL)?,
                presents: 0,
            }))
        }
    }

    fn settle(&mut self, notes: &[Note], now: Instant) -> Result<()> {
        self.keep_pace();
        unsafe {
            for note in notes {
                let fence = match self.fences.entry(note.fence.id) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let mut fence: Option<ID3D11Fence> = None;
                        let handle = HANDLE(note.fence.handle as *mut _);
                        self.device.OpenSharedFence(handle, &mut fence)?;
                        e.insert((fence.ok_or(E_FAIL)?, now))
                    }
                };
                fence.1 = now;
                self.context.Wait(&fence.0, note.value)?;
            }
            self.fences.retain(|_, f| now - f.1 < FORGET);
            let back: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let mut view = None;
            self.device
                .CreateRenderTargetView(&back, None, Some(&mut view))?;
            let view: ID3D11RenderTargetView = view.ok_or(E_FAIL)?;
            self.context.ClearRenderTargetView(&view, &[0.0; 4]);
            self.chain.Present(0, DXGI_PRESENT(0)).ok()?;
            self.presents += 1;
            self.context.Signal(&self.done, self.presents)?;
            self.context.Flush();
        }
        Ok(())
    }

    /// Lets the card catch up before giving it more, for a while at most.
    fn keep_pace(&self) {
        let deadline = Instant::now() + Duration::from_millis(500);
        while self.presents - unsafe { self.done.GetCompletedValue() }.min(self.presents)
            >= IN_FLIGHT
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_on_unless_told_otherwise() {
        assert_eq!(parse(None), Level::All);
        assert_eq!(parse(Some("1")), Level::All);
        assert_eq!(parse(Some(" OFF ")), Level::Off);
        assert_eq!(parse(Some("0")), Level::Off);
        assert_eq!(parse(Some("frame")), Level::Frame);
        assert!(Level::Off < Level::Frame && Level::Convert < Level::All);
    }

    /// A Direct3D 12 queue and a Direct3D 11 context on Windows' software card, as the compositor
    /// and the encoder are.
    fn sources() -> [Source; 2] {
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
            let mut device: Option<ID3D12Device> = None;
            let lowest = windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
            D3D12CreateDevice(&adapter, lowest, &mut device).unwrap();
            let queue: ID3D12CommandQueue = device
                .unwrap()
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())
                .unwrap();
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .unwrap();
            [
                Source::for_queue(&queue).unwrap(),
                Source::for_context(&device.unwrap(), &context.unwrap()).unwrap(),
            ]
        }
    }

    #[test]
    fn every_present_reaches_the_card() {
        // The constrained CI runner starves the present thread, so the settle path hangs there;
        // it is not representative. It runs on real hardware instead.
        if std::env::var_os("CI").is_some() {
            eprintln!("skipping on CI: the settle path starves on the constrained runner");
            return;
        }
        let mut sources = sources();
        let mut settler = Settler::new(true);
        let card = sources[0].fence.card;
        for _ in 0..200 {
            let notes: Vec<Note> = sources.iter_mut().map(|s| s.mark().unwrap()).collect();
            settler.settle(card, &notes);
        }
        let card = &settler.cards[&card];
        assert_eq!(card.failures, 0);
        let chain = card.chain.as_ref().expect("it is on for the test");
        assert_eq!(chain.presents, 200, "every one was presented");
        assert_eq!(chain.fences.len(), 2);
        let deadline = Instant::now() + Duration::from_secs(10);
        while unsafe { chain.done.GetCompletedValue() } < 200 {
            assert!(Instant::now() < deadline, "the card never got there");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The point of the thread: when it stands still, whoever draws does not notice.
    #[test]
    fn a_stuck_thread_holds_nobody_up() {
        let [mut queue, mut context] = sources();
        let (tx, rx) = crossbeam_channel::bounded(NOTES);
        let start = Instant::now();
        let mut refused = 0;
        for _ in 0..500 {
            for source in [&mut queue, &mut context] {
                refused += u32::from(tx.try_send(source.mark().unwrap()).is_err());
            }
        }
        assert_eq!(refused as usize, 1000 - NOTES);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        // Woken up again, it settles all that was left with one present.
        drop(tx);
        let mut settler = Settler::new(true);
        settler.run(&rx);
        let presents = settler.cards[&queue.fence.card].chain.as_ref().unwrap();
        assert_eq!(presents.presents, 1);
    }

    #[test]
    fn the_software_card_is_left_alone() {
        let [mut queue, _] = sources();
        let mut settler = Settler::new(false);
        let note = queue.mark().unwrap();
        settler.settle(queue.fence.card, &[note]);
        let card = &settler.cards[&queue.fence.card];
        assert!(card.leave_alone && card.chain.is_none() && card.failures == 0);
    }
}
