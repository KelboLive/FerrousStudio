//! Keeps Task Manager honest about how much of the graphics card we use.
//!
//! With hardware GPU scheduling on, Windows goes on counting a program as busy after its Direct3D 12
//! work is done, until the program puts something on screen. A program that draws a picture and then
//! rests until the next one is shown at 25 to 50 percent, and over 100 with no window at all, while
//! the card did next to nothing. Measured on Windows 11 26200 with an RTX 4070 Ti SUPER: drawing 60
//! times a second read 34 %, and 0.5 % with a tiny present after each drawing.
//!
//! So [`after`] does that present: 16 x 16 pixels into a swap chain that is not attached to
//! anything. It is ordered after the work on the graphics card, never waited for, and touches no
//! picture of ours. `FERROUS_GPU_SETTLE=0` turns it off.

use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::core::{Interface as _, Result, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, E_FAIL, GENERIC_ALL, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// A queue not heard from for this long is let go, and its device with it.
const FORGET: Duration = Duration::from_secs(20);
/// How long to leave it after a failure.
const RETRY: Duration = Duration::from_secs(30);

/// One graphics card's swap chain, and the queues that draw on that card.
struct Settler {
    card: LUID,
    device: ID3D11Device5,
    context: ID3D11DeviceContext4,
    chain: IDXGISwapChain1,
    queues: Vec<Queue>,
}

struct Queue {
    /// Held, so its address can't come to mean another queue.
    queue: ID3D12CommandQueue,
    fence12: ID3D12Fence,
    fence11: ID3D11Fence,
    value: u64,
    used: Instant,
}

struct State {
    on: bool,
    settlers: Vec<Settler>,
    not_before: Option<Instant>,
    failures: u32,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Call after handing `queue` the last work of a frame. Costs a few dozen microseconds and never
/// waits for the graphics card.
pub fn after(queue: &ID3D12CommandQueue) {
    let mut state = STATE.lock();
    let state = state.get_or_insert_with(|| State {
        on: !std::env::var("FERROUS_GPU_SETTLE").is_ok_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false"
            )
        }),
        settlers: Vec::new(),
        not_before: None,
        failures: 0,
    });
    let now = Instant::now();
    if !state.on || state.not_before.is_some_and(|t| now < t) {
        return;
    }
    if let Err(err) = state.settle(queue, now) {
        // A lost card, most likely: the next one gets new parts. It is only for looks, so it is not
        // tried for ever.
        log::warn!("GPU settle: {err}");
        state.settlers.clear();
        state.not_before = Some(now + RETRY);
        state.failures += 1;
        state.on = state.failures < 3;
    }
}

impl State {
    fn settle(&mut self, queue: &ID3D12CommandQueue, now: Instant) -> Result<()> {
        // SAFETY (all of this file): plain calls on objects held here or by the caller; the
        // immediate context is only used under the lock around `State`.
        let mut device: Option<ID3D12Device> = None;
        unsafe { queue.GetDevice(&mut device)? };
        let device = device.ok_or(E_FAIL)?;
        let card = unsafe { device.GetAdapterLuid() };
        let at = match self.settlers.iter().position(|s| s.card == card) {
            Some(at) => at,
            None => {
                self.settlers.push(Settler::new(card)?);
                log::info!("GPU settle: on");
                self.settlers.len() - 1
            }
        };
        self.settlers[at].settle(&device, queue, now)
    }
}

impl Settler {
    fn new(card: LUID) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
            let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(card)?;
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
            let device: ID3D11Device = device.ok_or(E_FAIL)?;
            let context: ID3D11DeviceContext = context.ok_or(E_FAIL)?;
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
            Ok(Self {
                card,
                device: device.cast()?,
                context: context.cast()?,
                chain,
                queues: Vec::new(),
            })
        }
    }

    fn settle(
        &mut self,
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
        now: Instant,
    ) -> Result<()> {
        self.queues.retain(|q| now - q.used < FORGET);
        let at = match self.queues.iter().position(|q| q.queue == *queue) {
            Some(at) => at,
            None => {
                let new = Queue::new(device, queue, &self.device, now)?;
                self.queues.push(new);
                self.queues.len() - 1
            }
        };
        let q = &mut self.queues[at];
        q.used = now;
        q.value += 1;
        unsafe {
            queue.Signal(&q.fence12, q.value)?;
            self.context.Wait(&q.fence11, q.value)?;
            let back: ID3D11Texture2D = self.chain.GetBuffer(0)?;
            let mut view = None;
            self.device
                .CreateRenderTargetView(&back, None, Some(&mut view))?;
            let view: ID3D11RenderTargetView = view.ok_or(E_FAIL)?;
            self.context.ClearRenderTargetView(&view, &[0.0; 4]);
            match self.chain.Present(0, DXGI_PRESENT_DO_NOT_WAIT) {
                // The ones before are still on their way; they will do.
                DXGI_ERROR_WAS_STILL_DRAWING => {
                    self.context.Flush();
                    Ok(())
                }
                shown => shown.ok(),
            }
        }
    }
}

impl Queue {
    fn new(
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
        device11: &ID3D11Device5,
        now: Instant,
    ) -> Result<Self> {
        unsafe {
            let fence12: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
            let child: ID3D12DeviceChild = fence12.cast()?;
            let handle = device.CreateSharedHandle(&child, None, GENERIC_ALL.0, PCWSTR::null())?;
            let mut fence11: Option<ID3D11Fence> = None;
            let opened = device11.OpenSharedFence(handle, &mut fence11);
            let _ = CloseHandle(handle);
            opened?;
            Ok(Self {
                queue: queue.clone(),
                fence12,
                fence11: fence11.ok_or(E_FAIL)?,
                value: 0,
                used: now,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two queues on Windows' software card, as the compositor and the window are: every call goes
    /// through, none of them holds the caller up, and the work it was ordered after gets done.
    #[test]
    fn settling_works_and_does_not_hold_up_the_caller() {
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
            let adapter: IDXGIAdapter = factory.EnumWarpAdapter().unwrap();
            let mut device: Option<ID3D12Device> = None;
            let level = windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
            D3D12CreateDevice(&adapter, level, &mut device).unwrap();
            let device = device.unwrap();
            let queues: [ID3D12CommandQueue; 2] = std::array::from_fn(|_| {
                device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())
                    .unwrap()
            });
            let mut state = State {
                on: true,
                settlers: Vec::new(),
                not_before: None,
                failures: 0,
            };
            let mut longest = Duration::ZERO;
            for frame in 0..240 {
                for queue in &queues {
                    let start = Instant::now();
                    state.settle(queue, start).unwrap();
                    if frame > 0 {
                        longest = longest.max(start.elapsed());
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(state.settlers.len(), 1, "one swap chain for the card");
            let queues = &state.settlers[0].queues;
            assert_eq!(queues.len(), 2);
            let deadline = Instant::now() + Duration::from_secs(5);
            for q in queues {
                assert_eq!(q.value, 240);
                while q.fence12.GetCompletedValue() < q.value {
                    assert!(Instant::now() < deadline, "the card never got there");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            // Generous for a shared build machine, and far below a wait for the screen.
            println!("longest call: {longest:?}");
            assert!(longest < Duration::from_millis(250), "{longest:?}");

            // A queue nobody uses any more is let go, so its device can be.
            let later = Instant::now() + FORGET + FORGET;
            let first = state.settlers[0].queues[0].queue.clone();
            state.settle(&first, later).unwrap();
            assert_eq!(state.settlers[0].queues.len(), 1);
        }
    }
}
