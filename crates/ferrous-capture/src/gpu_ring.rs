//! Capture-side publication of GPU frames.
//!
//! Two contracts share the same [`ferrous_core::SharedFrame`] shape:
//!
//! * [`Ring`] (re-exported from `ferrous-link`) is the copy ring: each accepted frame is
//!   `CopyResource`d into a private shared texture, then published. Media decode and the capture
//!   fallbacks still use it.
//! * [`HeldRing`] publishes the capture API's own surface instead. The API object that owns the
//!   surface (`Direct3D11CaptureFrame`) is kept in the frame's guard, so it is closed only once the
//!   compositor has let go of it. There is deliberately no copy in this path.
//!
//! The lanes are bounded at [`MAX_HELD`], the API's own pool at [`POOL_SURFACES`]. When every lane is still held by a consumer, a new frame is
//! dropped (its API object is closed immediately) instead of blocking capture. That keeps the
//! capture callback independent of the compositor, at the cost of the newest frame, never the one
//! already on screen.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ferrous_core::{SharedFence, SharedFrame, VideoFrame};
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11Device5, ID3D11DeviceContext, ID3D11DeviceContext4, ID3D11Fence,
    ID3D11Texture2D, D3D11_FENCE_FLAG_SHARED,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIResource1};

/// The copy ring, unchanged. Used when the API surface cannot be held/shared, and by media decode.
pub(crate) use ferrous_link::gpu_ring::Ring;

/// The most API surfaces a compositor may hold at once (the B2 ceiling).
pub(crate) const MAX_HELD: usize = 3;

/// How many surfaces a capture API's pool needs. Each lane keeps its last surface until a *newer*
/// frame replaces it, so with only [`MAX_HELD`] of them every surface ends up in a lane, the API has
/// nothing left to draw the next frame into, and no frame ever comes to free one: the picture stands
/// still for good after three frames. So there is one more for the next to land in, and one for the
/// picture that may be waiting its turn (see `wgc::late_picture_due`).
pub(crate) const POOL_SURFACES: usize = MAX_HELD + 2;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The ring's shared fence and its NT handle. Kept alive while any held frame references it.
struct FenceGuard {
    fence: ID3D11Fence,
    handle: HANDLE,
    id: u64,
}

impl Drop for FenceGuard {
    fn drop(&mut self) {
        // SAFETY: made by `CreateSharedHandle` and closed only here.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

// SAFETY: D3D11 fences and NT handles may be used from any thread.
unsafe impl Send for FenceGuard {}
unsafe impl Sync for FenceGuard {}

/// A fence other devices can open and wait on, if this device can make one.
fn shared_fence(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
) -> Option<(Arc<FenceGuard>, ID3D11DeviceContext4)> {
    let d5: ID3D11Device5 = device.cast().ok()?;
    let c4: ID3D11DeviceContext4 = context.cast().ok()?;
    // SAFETY: plain COM calls; the fence starts at 0 and the handle is anonymous (this process only).
    unsafe {
        let mut fence: Option<ID3D11Fence> = None;
        d5.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence)
            .ok()?;
        let fence = fence?;
        let handle = fence
            .CreateSharedHandle(None, 0x1000_0000, windows::core::PCWSTR::null())
            .ok()?;
        Some((
            Arc::new(FenceGuard {
                fence,
                handle,
                id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            }),
            c4,
        ))
    }
}

/// The adapter a D3D11 device runs on, as a single number.
fn adapter_luid(device: &ID3D11Device) -> windows::core::Result<i64> {
    let dxgi: IDXGIDevice = device.cast()?;
    // SAFETY: plain COM calls on live objects.
    let desc = unsafe { dxgi.GetAdapter()?.GetDesc()? };
    Ok((i64::from(desc.AdapterLuid.HighPart) << 32) | i64::from(desc.AdapterLuid.LowPart))
}

/// Why publishing an API surface failed.
#[derive(Debug)]
pub(crate) enum HeldError {
    /// All lanes are held by the consumer: the newest frame must be dropped.
    Full,
    /// The API's surface was not created with a shareable NT handle (the fixed capture fallback).
    NotShareable(windows::core::Error),
    /// The shared fence could not be signalled. The caller may retry the copy path.
    Device(windows::core::Error),
}

/// A rejected frame, with its surface still held so the caller can choose to copy it instead.
pub(crate) struct Rejected {
    pub error: HeldError,
    pub hold: SurfaceHold,
}

impl std::fmt::Display for HeldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full => write!(f, "all {MAX_HELD} held lanes are in use"),
            Self::NotShareable(e) => write!(f, "surface is not shareable: {e}"),
            Self::Device(e) => write!(f, "device error: {e}"),
        }
    }
}

type ReleaseAction = Box<dyn FnOnce() + Send>;

/// Keeps an API surface out of its producer's pool until the last consumer drops the frame.
/// `_texture` keeps the COM texture alive alongside the API object.
pub(crate) struct SurfaceHold {
    _texture: ID3D11Texture2D,
    release: Option<ReleaseAction>,
}

impl SurfaceHold {
    pub(crate) fn new(texture: ID3D11Texture2D, release: impl FnOnce() + Send + 'static) -> Self {
        Self {
            _texture: texture,
            release: Some(Box::new(release)),
        }
    }
}

impl Drop for SurfaceHold {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

/// One held surface. Its `Drop` closes the shared handle; `_hold` then gives the surface back to the
/// API (WGC `Close`).
struct HeldGuard {
    handle: HANDLE,
    _hold: SurfaceHold,
    /// The ring's fence stays open while any of its frames is held, so a consumer can
    /// still open it on first use even after the ring itself is dropped or recreated.
    _fence: Option<Arc<FenceGuard>>,
}

impl Drop for HeldGuard {
    fn drop(&mut self) {
        // SAFETY: made by `CreateSharedHandle` and closed only here.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

// SAFETY: the guard is only held and dropped, never used concurrently.
unsafe impl Send for HeldGuard {}
unsafe impl Sync for HeldGuard {}

/// A ring of *held API surfaces*, not copied textures.
pub(crate) struct HeldRing {
    size: (u32, u32),
    luid: i64,
    /// Only present when the device can make a shared fence.
    context: Option<ID3D11DeviceContext4>,
    fence: Option<Arc<FenceGuard>>,
    fence_value: u64,
    /// One lane per frame the consumer may hold. `None` means the lane is free.
    lanes: Vec<Option<Arc<HeldGuard>>>,
    next: usize,
    /// Stable frame id and sequence per texture pointer (WGC rotates a small pool).
    ids: HashMap<usize, (u64, u64)>,
    high_water: usize,
    dropped: u64,
}

impl HeldRing {
    pub(crate) fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        w: u32,
        h: u32,
    ) -> windows::core::Result<Self> {
        let fence = shared_fence(device, context);
        if fence.is_none() {
            // A held surface is already complete when the API hands it over; without a shared fence
            // the consumer simply samples it. No wait is needed, so this is still copy-free.
            log::info!(
                "GPU capture: no shared fence on this device; held frames are published unfenced"
            );
        }
        Ok(Self {
            size: (w, h),
            luid: adapter_luid(device)?,
            context: fence.as_ref().map(|(_, c4)| c4.clone()),
            fence: fence.map(|(f, _)| f),
            fence_value: 0,
            lanes: (0..MAX_HELD).map(|_| None).collect(),
            next: 0,
            ids: HashMap::new(),
            high_water: 0,
            dropped: 0,
        })
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The most lanes seen held at once since the last [`take_high_water`](Self::take_high_water).
    pub(crate) fn take_high_water(&mut self) -> usize {
        std::mem::take(&mut self.high_water)
    }

    /// Frames dropped because every lane was still held.
    pub(crate) fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }

    /// Number of lanes a consumer still holds.
    pub(crate) fn outstanding(&self) -> usize {
        outstanding_of(&self.lanes)
    }

    fn free_lane(&mut self) -> Option<usize> {
        free_lane_of(&self.lanes, &mut self.next)
    }

    fn id_for(&mut self, texture: &ID3D11Texture2D) -> (u64, u64) {
        let key = Interface::as_raw(texture) as usize;
        let entry = self
            .ids
            .entry(key)
            .or_insert_with(|| (NEXT_ID.fetch_add(1, Ordering::Relaxed), 0));
        entry.1 += 1;
        *entry
    }

    /// Publishes `texture` (the API's own surface), keeping `hold` alive until the consumer drops the
    /// frame. `Err(Full)` means every lane was held: the newest frame is dropped and the caller should
    /// release `hold`. Any other error leaves the surface intact so the caller can copy it instead.
    pub(crate) fn publish(
        &mut self,
        texture: &ID3D11Texture2D,
        hold: SurfaceHold,
    ) -> Result<Option<VideoFrame>, Rejected> {
        let Some(lane) = self.free_lane() else {
            self.dropped += 1;
            return Err(Rejected {
                error: HeldError::Full,
                hold,
            });
        };
        let resource: IDXGIResource1 = match texture.cast() {
            Ok(resource) => resource,
            Err(e) => {
                return Err(Rejected {
                    error: HeldError::NotShareable(e),
                    hold,
                })
            }
        };
        // Read and write access for the consumer's device (0x8000_0000 | 1).
        // SAFETY: no name and no security attributes: an anonymous handle, valid in this process.
        let handle = match unsafe {
            resource.CreateSharedHandle(None, 0x8000_0001, windows::core::PCWSTR::null())
        } {
            Ok(handle) => handle,
            Err(e) => {
                return Err(Rejected {
                    error: HeldError::NotShareable(e),
                    hold,
                })
            }
        };
        let (id, seq) = self.id_for(texture);
        let mut shared_fence = None;
        if let (Some(fence), Some(context)) = (&self.fence, &self.context) {
            self.fence_value += 1;
            // SAFETY: the fence belongs to this device; the flush sends the signal on its way. The
            // held surface itself is already complete; the fence orders the consumer's queue.
            let signal = unsafe {
                context.Signal(&fence.fence, self.fence_value).map(|()| {
                    context.Flush();
                })
            };
            if let Err(e) = signal {
                // SAFETY: the handle was created just above and is not part of a frame yet.
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Err(Rejected {
                    error: HeldError::Device(e),
                    hold,
                });
            }
            shared_fence = Some(SharedFence {
                id: fence.id,
                handle: fence.handle.0 as usize,
                value: self.fence_value,
            });
        }
        let guard = Arc::new(HeldGuard {
            handle,
            _hold: hold,
            _fence: self.fence.clone(),
        });
        self.lanes[lane] = Some(guard.clone());
        let shared = SharedFrame {
            id,
            seq,
            handle: handle.0 as usize,
            luid: self.luid,
            // The lane above and this frame share the same guard: the surface stays open until the
            // consumer has dropped the frame *and* a newer one takes the lane (see `POOL_SURFACES`).
            // That second part also keeps it from being drawn over while the GPU still reads it.
            guard,
            fence: shared_fence,
        };
        self.note_high_water();
        Ok(Some(VideoFrame::from_gpu(self.size.0, self.size.1, shared)))
    }

    fn note_high_water(&mut self) {
        let held = outstanding_of(&self.lanes);
        self.high_water = self.high_water.max(held);
    }
}

/// A lane is free when the ring is its only owner: a consumer clone elsewhere means held.
fn free_lane_of<T>(lanes: &[Option<Arc<T>>], next: &mut usize) -> Option<usize> {
    let n = lanes.len();
    let i = (0..n)
        .map(|k| (*next + k) % n)
        .find(|&i| lanes[i].as_ref().is_none_or(|g| Arc::strong_count(g) == 1))?;
    *next = (i + 1) % n;
    Some(i)
}

fn outstanding_of<T>(lanes: &[Option<Arc<T>>]) -> usize {
    lanes
        .iter()
        .filter(|l| l.as_ref().is_some_and(|g| Arc::strong_count(g) > 1))
        .count()
}

/// True when `frame` was published by [`HeldRing`] (the API surface itself), not copied into a
/// private ring. Used by the hardware tests to prove the zero-copy path was actually taken.
#[cfg(test)]
pub(crate) fn is_held_frame(frame: &VideoFrame) -> bool {
    frame
        .gpu
        .as_ref()
        .is_some_and(|shared| (shared.guard.as_ref() as &dyn std::any::Any).is::<HeldGuard>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pool_ceiling_is_three_frames() {
        assert_eq!(MAX_HELD, 3);
    }

    /// The freeze of 2027-01-01: an API that can only deliver into a surface nobody has must keep
    /// delivering, although the ring lets go of a surface only when the next frame arrives.
    #[test]
    fn a_capture_never_runs_out_of_surfaces() {
        let delivered = |surfaces: usize| {
            let mut next = 0;
            let mut lanes: Vec<Option<Arc<()>>> = (0..MAX_HELD).map(|_| None).collect();
            let mut on_screen = None;
            (0..600)
                .take_while(|_| {
                    // The picture on screen is in a lane too. One more may be waiting its turn.
                    let open = lanes.iter().flatten().count() + usize::from(surfaces > MAX_HELD);
                    if open >= surfaces {
                        return false;
                    }
                    let lane = free_lane_of(&lanes, &mut next).expect("one picture on screen");
                    let frame = Arc::new(());
                    lanes[lane] = Some(frame.clone());
                    on_screen.replace(frame);
                    true
                })
                .count()
        };
        assert_eq!(delivered(MAX_HELD), MAX_HELD, "what froze");
        assert_eq!(delivered(POOL_SURFACES), 600);
    }

    /// Three consumers holding three lanes mean the fourth frame is dropped without GPU work.
    #[test]
    fn a_full_pool_drops_the_newest_frame() {
        let mut next = 0;
        let lanes: Vec<Option<Arc<u32>>> =
            (0..MAX_HELD).map(|i| Some(Arc::new(i as u32))).collect();
        assert_eq!(outstanding_of(&lanes), 0, "no consumer clone yet");
        assert_eq!(
            free_lane_of(&lanes, &mut next),
            Some(0),
            "a lone ring owns them"
        );

        // Give each lane to a consumer: the lanes are now held.
        let _held: Vec<Arc<u32>> = lanes.iter().flatten().cloned().collect();
        assert_eq!(free_lane_of(&lanes, &mut next), None);
        assert_eq!(outstanding_of(&lanes), MAX_HELD);
    }

    /// When one consumer lets go, exactly that lane becomes reusable; the ring never grows.
    #[test]
    fn a_released_lane_is_reused() {
        let mut next = 0;
        let lanes: Vec<Option<Arc<u32>>> = (0..MAX_HELD).map(|_| Some(Arc::new(0))).collect();
        let mut held: Vec<Arc<u32>> = lanes.iter().flatten().cloned().collect();
        assert_eq!(free_lane_of(&lanes, &mut next), None);
        held.remove(1);
        assert_eq!(free_lane_of(&lanes, &mut next), Some(1));
        assert_eq!(outstanding_of(&lanes), MAX_HELD - 1);
    }

    /// Lanes are scanned round-robin, so a producer never biases one texture.
    #[test]
    fn lanes_are_scanned_round_robin() {
        let mut next = 0;
        let lanes: Vec<Option<Arc<u32>>> = (0..MAX_HELD).map(|_| None).collect();
        assert_eq!(free_lane_of(&lanes, &mut next), Some(0));
        assert_eq!(free_lane_of(&lanes, &mut next), Some(1));
        assert_eq!(free_lane_of(&lanes, &mut next), Some(2));
        assert_eq!(free_lane_of(&lanes, &mut next), Some(0));
    }
}
