//! One BGRA→NV12 conversion per output group, read by N NVENC sessions (B1).
//!
//! Before B1 every [`GpuEncoder`](crate::encoder::GpuEncoder) owned its own BGRA canvas slots, its
//! own video processor and its own NV12 input pool: two outputs at the same size ran
//! `VideoProcessorBlt` twice. This module owns the conversion side of a group instead:
//!
//! ```text
//! canvas (BGRA, wgpu D3D12)
//!   └─ one copy into a shared BGRA slot (or D1-B composing straight into it)
//!        └─ one video-processor blit → the shared NV12 ring (this module)
//!             ├─ session A registers the same NV12 textures, packets → muxer A
//!             └─ session B registers the same NV12 textures, packets → muxer B
//! ```
//!
//! ## What is shared, and what is not
//!
//! A [`Conversions`] is keyed by [`ConversionKey`] — input size, **output** size, pixel format and
//! colour space. It says nothing about codec, rate control, preset, B-frames, GOP or multipass:
//! those are the session's identity ([`ConfigHash`](crate::share::ConfigHash)) and stay per
//! session. Two outputs with different encoding configs at the same size therefore share one
//! conversion and run two sessions. That is the whole point of B1.
//!
//! All sessions of a group read the *same* NV12 textures, but each opens them on **its own D3D11
//! device** (through an NT handle): NVENC's D3D11 path is driven from one thread per device, and
//! two sessions encoding on one device returns `NV_ENC_ERR_INVALID_DEVICE` from
//! `nvEncLockBitstream` on this driver. Each session therefore has its own device, its own NVENC
//! session, and its own registration of the shared textures; the texture memory is shared, the
//! device is not.
//!
//! ## Rings
//!
//! * **BGRA slots** ([`BGRA_SLOTS`], three): the D3D12 compositor copies (or composes) the canvas
//!   into one, then signals [`Conversions::ready_fence`] with the frame's [`Pending::value`]. The
//!   conversion thread waits for that value on its D3D11 context, blits, then signals
//!   `Conversions::free_fence` so the render thread can reuse the slot.
//! * **NV12 slots** (`depth`, at least the largest session's `input_pool_size()`, never fewer than
//!   `MIN_INPUT_POOL`: each holds one converted picture (`value`) and a
//!   reader count (`refs`). The conversion thread writes one, then signals
//!   [`Conversions::resolved_fence`] at the frame value.
//! * **Cursors**: one per session, the *oldest frame it may still read*. It stays on the last
//!   picture the session acquired (repeats re-read it) and advances when a newer picture is
//!   acquired. A slot may be rewritten only when `refs == 0` *and* every live session's cursor is
//!   on a later frame than the slot's value.
//!
//! ## Lifetime protocol (the precise contract)
//!
//! Writing a slot (conversion thread, one writer):
//! 1. The slot is picked by `Conversions::claim_slot`: `refs == 0` and (never used, or
//!    `slot.value < min(cursor over live sessions)`).
//! 2. `VideoProcessorBlt` writes the slot, then `slot.value = frame` (release store) and the
//!    `resolved` fence is signalled at `frame`. Signal order on the D3D11 context (blit → signals)
//!    is what makes the picture visible to a session that sees the fence.
//!
//! Reading a slot (each session, on its encoder thread):
//! 1. Wait for `resolved >= frame`. The wait may collect already-submitted pictures (only when the
//!    session's pool is full, so a packet is guaranteed) — that releases slots the conversion
//!    thread may be waiting for. The render thread never waits.
//! 2. Find the slot whose `value == frame`. If none, the conversion thread dropped the frame (no
//!    slot was free within `SLOT_WAIT`); the session repeats its last picture instead.
//! 3. `acquire(slot)`: `refs += 1`, *then* `cursor = frame`. The order matters: the cursor is what
//!    lets the writer reuse older slots, so it must not move before the reference exists. Leaving
//!    it *on* `frame` is what keeps the last picture safe from repeats.
//! 4. Register the texture with NVENC on first use (lazily, as the ring grows), encode it. Each
//!    submission (a new picture or a repeat) holds one reference.
//! 5. When the submission is collected (the packet has been locked and delivered), `release(slot)`
//!    and, if this session was the last user, unmap the NVENC input. Unmapping is per session;
//!    releasing is what eventually frees the shared slot.
//!
//! A session that stops (detach, error) calls [`Cursor::finish`], which removes it from the
//! minimum: its past frames can then be rewritten. It is called after the worker has collected
//! everything (flush), never before.
//!
//! Because a repeat re-submits the last slot, refs stay positive while NVENC can still read it, so
//! a rewrite can never land under an in-flight encode.
//!
//! ## Backpressure
//!
//! The conversion thread never blocks the render thread: [`Conversions::begin`] refuses a frame
//! when no BGRA slot is free, and the render thread skips that frame (the existing "encoder is
//! behind" policy, counted as `stalled`). The conversion thread waits at most `SLOT_WAIT` for a
//! free NV12 slot, then resolves the frame with no picture; sessions then repeat. Waiting forever
//! would deadlock with a session that is itself waiting for that conversion, so the wait is bounded
//! by design. A session also bounds its own wait for `resolved` (see the encoder's crate docs).
//!
//! A frame **no live session accepted** (every job queue was full) is [`Conversions::discard`]ed
//! instead of converted. Publishing a value nobody will acquire is the one publication the ring
//! cannot recover from: the value is ahead of every cursor, so it is never claimable, and with a
//! shallow ring it pins the last remaining slot (see the `Roster` tests). Such refusals are counted
//! as `feed_refused`, apart from `stalled`.

use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, LUID, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12Device, ID3D12Fence, ID3D12Resource, D3D12_FENCE_FLAG_SHARED,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4, IDXGIResource1,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

/// Shared BGRA canvas slots. Three: one being written, one being converted, one spare. Same depth
/// as the pre-B1 per-session ring, because it serves the same D3D12→D3D11 handshake.
pub const BGRA_SLOTS: usize = 3;
/// Ids for the process's conversion groups, so a session's log line can name the ring it reads.
/// One per [`Conversions`], assigned in creation order; never reused.
static NEXT_GROUP_ID: AtomicU64 = AtomicU64::new(1);
/// How long the conversion thread waits for a session to release an NV12 slot before dropping the
/// frame. Bounded on purpose: a session blocked waiting for this conversion cannot release, and an
/// unbounded wait would deadlock the group.
const SLOT_WAIT: Duration = Duration::from_millis(100);
/// Event wait quantum while a session waits for the conversion fence.
const FENCE_POLL_MS: u32 = 4;
/// GENERIC_ALL, for shared handles.
const GENERIC_ALL: u32 = 0x1000_0000;

/// Pixel format of the shared conversion ring. NV12 today; the enum keeps the key explicit so a
/// P010 ring cannot be confused with an NV12 one if one is added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConversionFormat {
    Nv12,
}

/// Colour handling of the conversion: BGRA sRGB full range in, BT.709 limited range out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColourSpace {
    Bt709Limited,
}

/// What has to match before two sessions can read the same NV12 ring.
///
/// Deliberately independent of the encoding configuration: codec, rate control, preset, B-frames,
/// GOP and multipass belong to the session identity, not to the picture both sessions read.
///
/// The frame rate is not part of the key either. It only feeds the video processor's content
/// description, which describes a progressive BGRA→NV12 conversion; NVENC's rate control and
/// timestamps are per session. Two outputs at different frame rates (say a 30 fps link and a 60 fps
/// recording) therefore still share one conversion safely.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConversionKey {
    /// Canvas size the compositor feeds (the BGRA slot size).
    pub input: (u32, u32),
    /// Encoded size the video processor scales to (the NV12 slot size).
    pub output: (u32, u32),
    pub format: ConversionFormat,
    pub colour: ColourSpace,
}

impl ConversionKey {
    /// The key for the compositor's BGRA canvas feeding an NV12 encoder at `output`.
    pub const fn nv12(input: (u32, u32), output: (u32, u32)) -> Self {
        Self {
            input,
            output,
            format: ConversionFormat::Nv12,
            colour: ColourSpace::Bt709Limited,
        }
    }

    /// One NV12 slot of this key, in bytes (a VRAM estimate).
    pub const fn bytes_per_frame(self) -> u64 {
        self.output.0 as u64 * self.output.1 as u64 * 3 / 2
    }
}

/// A frame the render thread is about to copy into a BGRA slot.
#[derive(Clone, Copy, Debug)]
pub struct Pending {
    /// Index into the BGRA ring ([`BGRA_SLOTS`]).
    pub slot: usize,
    /// Frame value: unique, increasing, signalled on the ready/free/resolved fences.
    pub value: u64,
}

/// One session's position in the ring: the **oldest frame value it may still read**.
///
/// It starts at the next frame value the session will be fed (frames already handed out are past it)
/// and advances to `frame` when the session acquires the slot for `frame`. Keeping it at `frame`
/// (not `frame + 1`) is what protects the last picture: a repeat re-reads that slot at any tick, so
/// the writer must not reuse it until this session has acquired a newer picture.
pub struct Cursor {
    /// The oldest frame value this session may still read; `u64::MAX` once finished.
    reached: AtomicU64,
    /// The worker has exited (normally or after an error) and collected everything it will.
    done: AtomicBool,
}

impl Cursor {
    fn new(reached: u64) -> Self {
        Self {
            reached: AtomicU64::new(reached),
            done: AtomicBool::new(false),
        }
    }

    /// This session has acquired the slot for `value`; it holds `value` (and may repeat it) from now
    /// on, and everything older is finished. Called after `acquire`, never before.
    pub(crate) fn reach(&self, value: u64) {
        self.reached.store(value, Ordering::SeqCst);
    }

    /// The session has stopped and will not read another slot. Its frames may be rewritten even if
    /// the session never reached them.
    pub fn finish(&self) {
        self.done.store(true, Ordering::SeqCst);
        self.reached.store(u64::MAX, Ordering::SeqCst);
    }

    fn blocks(&self) -> Option<u64> {
        if self.done.load(Ordering::SeqCst) {
            None
        } else {
            Some(self.reached.load(Ordering::SeqCst))
        }
    }
}

/// One NV12 input texture, created once on the conversion device and opened by every session.
struct Slot {
    texture: ID3D11Texture2D,
    /// NT handle the sessions open the texture with (OpenSharedResource1). Kept as an integer
    /// so the slot stays `Send + Sync`; Windows handles are process-wide identifiers.
    handle: isize,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // SAFETY: the handle was created for this slot and is closed once.
        unsafe {
            let _ = CloseHandle(HANDLE(self.handle as *mut core::ffi::c_void));
        }
    }
}

/// The lifetime state of one NV12 slot: what it holds and who still reads it.
///
/// Kept separate from the texture (and free of any GPU object) so the reuse rule — the part that
/// must never race — is testable without a GPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SlotState {
    /// The frame value the slot holds; 0 when it has never been written.
    value: u64,
    /// Submissions (across every session) that may still read this slot.
    refs: usize,
    /// The converter has picked this slot for the frame it is converting right now (E9).
    ///
    /// It is set inside the same lock as the choice and cleared when the picture is published, so a
    /// shrink that runs in between cannot free a slot a blit is about to write. Without it the
    /// tail could disappear between `claim_slot` and `publish`, which is the one race the "no
    /// allocation per frame" argument would otherwise hide.
    claimed: bool,
    /// Which texture this is: a slot dropped and made again at the same index gets a new number, and
    /// one that merely saw the ring grow keeps its own. Whoever cached something about the texture
    /// (a session's registration, the converter's view) compares this.
    born: u64,
}

/// The NV12 ring's bookkeeping: slot states plus one cursor per live session.
///
/// This is the whole safety argument of B1 in data form, and the only place that decides when a
/// slot may be overwritten:
///
/// * A slot is **claimable** when no submission reads it (`refs == 0`) and every live session has
///   moved to a later picture (`value < min(cursor)`), or it has never been written. The cursor
///   stays at the last picture a session acquired, because repeats re-read it.
/// * A **read** adds a reference per submission; the reference is released when the packet has been
///   collected, so a rewrite can never land under an in-flight encode.
/// * A **finished** session stops constraining the minimum, so an output that detaches cannot pin
///   the ring.
#[derive(Default)]
struct Roster {
    slots: Vec<SlotState>,
    cursors: Vec<Arc<Cursor>>,
    /// The last [`SlotState::born`] given out.
    births: u64,
}

impl Roster {
    fn new(depth: usize) -> Self {
        let mut roster = Self::default();
        roster.ensure(depth);
        roster
    }

    fn ensure(&mut self, depth: usize) {
        while self.slots.len() < depth {
            self.births += 1;
            self.slots.push(SlotState {
                born: self.births,
                ..SlotState::default()
            });
        }
    }

    fn born(&self, slot: usize) -> Option<u64> {
        self.slots.get(slot).map(|s| s.born)
    }

    fn join(&mut self, cursor: Arc<Cursor>) {
        self.cursors.push(cursor);
        // Sessions that stopped hold nothing; dropping them keeps the minimum meaningful.
        self.cursors.retain(|c| !c.done.load(Ordering::SeqCst));
    }

    /// The lowest frame value any live session has not yet reached; `u64::MAX` when none is live.
    fn min_cursor(&self) -> u64 {
        self.cursors
            .iter()
            .filter_map(|c| c.blocks())
            .min()
            .unwrap_or(u64::MAX)
    }

    /// The slot the conversion thread may overwrite for `value`.
    ///
    /// Reserves it: the returned slot has `claimed` set until [`Self::publish`] (or
    /// [`Self::abandon`]), so a concurrent shrink cannot drop it between the choice and the blit.
    fn claim(&mut self, min_cursor: u64) -> Option<usize> {
        let index = self
            .slots
            .iter()
            .position(|s| !s.claimed && s.refs == 0 && (s.value == 0 || s.value < min_cursor))?;
        self.slots[index].claimed = true;
        Some(index)
    }

    /// Gives back a claim whose conversion failed before it published anything.
    fn abandon(&mut self, slot: usize) {
        if let Some(s) = self.slots.get_mut(slot) {
            s.claimed = false;
        }
    }

    /// Drops claimable slots from the tail while the ring is deeper than `want` (E9).
    ///
    /// The claimable rule is the converter's own: no submission reads the slot (`refs == 0`), the
    /// converter is not writing it (`claimed`), and every live session has moved past the picture
    /// it holds (`value < min_cursor`) — exactly the condition under which the converter could
    /// overwrite it. Freeing only the *tail* keeps the indices dense, and a slot that fails the
    /// rule stops the shrink rather than being skipped, so the ring never ends up with a hole a
    /// session could still be reading.
    ///
    /// Returns how many slots were dropped (the caller truncates the textures by the same count).
    fn shrink_to(&mut self, want: usize, min_cursor: u64) -> usize {
        let want = want.max(crate::MIN_INPUT_POOL);
        let mut dropped = 0;
        while self.slots.len() > want {
            let last = match self.slots.last() {
                Some(slot) => *slot,
                None => break,
            };
            let claimable =
                !last.claimed && last.refs == 0 && (last.value == 0 || last.value < min_cursor);
            if !claimable {
                break;
            }
            self.slots.pop();
            dropped += 1;
        }
        dropped
    }

    fn publish(&mut self, slot: usize, value: u64) {
        if let Some(s) = self.slots.get_mut(slot) {
            s.value = value;
            s.claimed = false;
        }
    }

    fn find(&self, value: u64) -> Option<usize> {
        self.slots.iter().position(|s| s.value == value)
    }

    fn acquire(&mut self, slot: usize) {
        if let Some(s) = self.slots.get_mut(slot) {
            s.refs += 1;
        }
    }

    /// Drops one submission's reference; returns the number still holding the slot.
    fn release(&mut self, slot: usize) -> usize {
        match self.slots.get_mut(slot) {
            Some(s) => {
                debug_assert!(s.refs > 0, "released an NV12 slot nobody acquired");
                s.refs = s.refs.saturating_sub(1);
                s.refs
            }
            None => 0,
        }
    }

    fn len(&self) -> usize {
        self.slots.len()
    }
}

/// The NV12 ring: textures (index-aligned with the roster) and their lifetime state.
/// The NV12 ring the sessions read.
struct Ring {
    slots: Vec<Slot>,
    roster: Roster,
}

/// The BGRA ring's render-thread state.
struct BgRing {
    opened: Vec<ID3D12Resource>,
    /// Owned so the shared handle's resource outlives the D3D12 wrapper.
    _shared: Vec<ID3D11Texture2D>,
    last_use: [u64; BGRA_SLOTS],
    next: usize,
}

enum Job {
    Convert {
        bgra: usize,
        value: u64,
        pts: u64,
    },
    /// The frame was refused by every live session (full job queues) before it was converted:
    /// resolve it without a picture and release its BGRA slot. See [`Conversions::discard`].
    Discard {
        value: u64,
    },
    Stop,
}

/// The shared conversion side of an encoder group: BGRA slots, one video processor, the NV12 ring,
/// the fences and the reader bookkeeping. Cheap to clone (`Arc`).
pub struct Conversions {
    key: ConversionKey,
    /// Process-unique id of this conversion group, for the session logs.
    group: u64,
    luid: LUID,
    device: ID3D11Device,
    /// D3D12→D3D11: the BGRA slot for `value` holds the canvas once this reaches `value`.
    ready: ID3D12Fence,
    /// D3D11→D3D12: the converter has read the BGRA slot for `value`; the render thread may reuse it.
    free: ID3D12Fence,
    /// D3D11→sessions: frame `value` has been resolved (converted, dropped, or discarded); sessions
    /// look up the slot and encode, or repeat if there is none.
    resolved: ID3D12Fence,
    bg: Mutex<BgRing>,
    slots: Mutex<Ring>,
    /// The pool each live session asked for (E9). The ring's depth is the **largest** of these, not
    /// their sum: sessions share the slots, and one slot can serve any of them (the claim rule needs
    /// `refs == 0` and every cursor past its picture). Releasing the deepest claim shrinks the ring
    /// back to the next one, so a stopped recording no longer leaves its spare slots allocated.
    depth_claims: Mutex<Vec<(u64, usize)>>,
    /// Ids for [`Self::claim_depth`]; never reused, so a stale release cannot drop a live claim.
    next_claim: AtomicU64,
    /// `create_slots` calls that actually allocated: a bench shows this flat at steady state.
    slot_allocations: AtomicU64,
    /// Last frame value handed out by [`Self::begin`]; the next one is `+ 1`.
    next_value: AtomicU64,
    /// `VideoProcessorBlt` calls that wrote a slot.
    conversions: AtomicU64,
    /// Frames resolved without a picture because no NV12 slot was free in time.
    dropped: AtomicU64,
    /// Frames [Self::begin] refused because the renderer had filled every BGRA slot.
    stalled: AtomicU64,
    /// Frames [Self::discard] released because no live session accepted them (their job queues
    /// were full). Kept apart from `stalled` so a full session queue is visible without a wedge.
    feed_refused: AtomicU64,
    jobs: Sender<Job>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Conversions {
    /// Creates the BGRA slots and the NV12 ring, and starts the conversion thread.
    ///
    /// # Safety
    /// `d3d12` must be the compositor's live device (the BGRA slots are opened on it).
    pub unsafe fn new(
        d3d12: &ID3D12Device,
        key: ConversionKey,
        fps: u32,
        depth: usize,
    ) -> anyhow::Result<Arc<Self>> {
        let luid: LUID = d3d12.GetAdapterLuid();
        let (device, context) = create_device(luid)?;
        let device5: ID3D11Device5 = device.cast()?;
        let context4: ID3D11DeviceContext4 = context.cast()?;
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext1 = context.cast()?;

        let ready: ID3D12Fence = d3d12.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
        let free: ID3D12Fence = d3d12.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
        let resolved: ID3D12Fence = d3d12.CreateFence(0, D3D12_FENCE_FLAG_SHARED)?;
        let ready11 = open_fence(&device5, d3d12, &ready)?;
        let free11 = open_fence(&device5, d3d12, &free)?;
        let resolved11 = open_fence(&device5, d3d12, &resolved)?;
        let wait_event = CreateEventW(None, false, false, PCWSTR::null())?;

        // Shared BGRA canvas slots: D3D12 copies into them, D3D11's video processor reads them.
        let (iw, ih) = key.input;
        let bgra_desc = D3D11_TEXTURE2D_DESC {
            Width: iw,
            Height: ih,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0)
                as u32,
        };
        let mut shared = Vec::with_capacity(BGRA_SLOTS);
        let mut opened = Vec::with_capacity(BGRA_SLOTS);
        for _ in 0..BGRA_SLOTS {
            let mut tex: Option<ID3D11Texture2D> = None;
            device.CreateTexture2D(&bgra_desc, None, Some(&mut tex))?;
            let tex = tex.ok_or_else(|| anyhow::anyhow!("no BGRA slot texture"))?;
            let handle = tex.cast::<IDXGIResource1>()?.CreateSharedHandle(
                None,
                GENERIC_ALL,
                PCWSTR::null(),
            )?;
            let mut res: Option<ID3D12Resource> = None;
            let open = d3d12.OpenSharedHandle(handle, &mut res);
            let _ = CloseHandle(handle);
            open?;
            opened.push(res.ok_or_else(|| anyhow::anyhow!("couldn't open a BGRA slot on D3D12"))?);
            shared.push(tex);
        }

        // The video processor: BGRA (sRGB-encoded, full range) -> NV12 (BT.709, limited range),
        // scaling to the output size when it differs from the canvas.
        let rate = DXGI_RATIONAL {
            Numerator: fps.max(1),
            Denominator: 1,
        };
        let (ow, oh) = key.output;
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: iw,
            InputHeight: ih,
            OutputFrameRate: rate,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_QUALITY,
        };
        let vp_enum = vdev.CreateVideoProcessorEnumerator(&content)?;
        let vp = vdev.CreateVideoProcessor(&vp_enum, 0)?;
        vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        vctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
        let mut in_views = Vec::with_capacity(BGRA_SLOTS);
        for tex in &shared {
            let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                FourCC: 0,
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPIV {
                        MipSlice: 0,
                        ArraySlice: 0,
                    },
                },
            };
            let mut view = None;
            vdev.CreateVideoProcessorInputView(tex, &vp_enum, &desc, Some(&mut view))?;
            in_views.push(view.ok_or_else(|| anyhow::anyhow!("no video processor input view"))?);
        }

        // The NV12 ring. Depth comes from the largest session pool in the group; it can grow when a
        // session with a deeper pipeline joins (see `ensure_depth`). Floored at `MIN_INPUT_POOL`
        // (F2) so no profile can open a two-slot ring, where one orphaned picture would leave no
        // slot the converter could ever claim again.
        let slots = create_slots(&device, key, depth.max(crate::MIN_INPUT_POOL))?;

        // Unbounded because the BGRA ring is the real bound: at most BGRA_SLOTS frames can be
        // in flight, so at most that many conversion jobs exist. An unbounded channel also means
        // convert can never silently fail and leave a session waiting for a frame that will not
        // be converted.
        let (tx, rx) = unbounded::<Job>();
        let ring = Arc::new(Self {
            key,
            group: NEXT_GROUP_ID.fetch_add(1, Ordering::Relaxed),
            luid,
            device: device.clone(),
            ready,
            free,
            resolved,
            bg: Mutex::new(BgRing {
                opened,
                _shared: shared.clone(),
                last_use: [0; BGRA_SLOTS],
                next: 0,
            }),
            slots: Mutex::new(Ring {
                roster: Roster::new(slots.len()),
                slots,
            }),
            next_value: AtomicU64::new(0),
            depth_claims: Mutex::new(Vec::new()),
            next_claim: AtomicU64::new(1),
            slot_allocations: AtomicU64::new(1),
            conversions: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            stalled: AtomicU64::new(0),
            feed_refused: AtomicU64::new(0),
            jobs: tx,
            thread: Mutex::new(None),
        });
        let settle =
            crate::settle::Source::context(&device, &context, crate::settle::Level::Convert);
        let converter = Converter {
            ring: Arc::downgrade(&ring),
            context,
            context4,
            vdev,
            vp_enum,
            vctx,
            vp,
            in_views,
            out_views: Vec::new(),
            ready11,
            free11,
            resolved11,
            wait_event,
            settle,
            _device: device,
        };
        // The converter owns its immediate context and raw fence handles; it is moved to its own
        // thread whole and never shared.
        let boxed = SendBox(converter);
        let handle = std::thread::Builder::new()
            .name("gpu-convert".into())
            .spawn(move || run_converter(boxed, rx))?;
        *ring.thread.lock() = Some(handle);
        Ok(ring)
    }

    /// The conversion key this group was built for.
    pub fn key(&self) -> ConversionKey {
        self.key
    }

    /// Process-unique id of this conversion group. Every session built on the ring logs it, so a
    /// `2 sessions / 1 group` line can be matched to the group's one conversion.
    pub fn group_id(&self) -> u64 {
        self.group
    }

    /// The adapter the ring and its sessions must live on.
    pub fn luid(&self) -> LUID {
        self.luid
    }

    /// The conversion device (owns the NV12 textures and the video processor).
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Number of NV12 slots (the ring depth).
    pub fn depth(&self) -> usize {
        self.slots.lock().roster.len()
    }

    /// Claims `depth` slots for a session and grows the ring to the **largest** live claim (E9).
    ///
    /// Returns an id for [`Self::release_depth`]. Called on the control path (a session opening),
    /// never per frame. Existing sessions register the new textures lazily on their next frame,
    /// before they acquire them (which texture a slot is comes with its handle).
    pub fn claim_depth(&self, depth: usize) -> anyhow::Result<u64> {
        let id = self.next_claim.fetch_add(1, Ordering::Relaxed);
        {
            let mut claims = self.depth_claims.lock();
            claims.push((id, depth));
        }
        // Let go of the lock before the `if`: held in its condition it lasts through the body, which
        // takes it again.
        let want = crate::desired_depth(&self.depth_claims.lock());
        if let Err(e) = self.grow_to(want) {
            // Undo the claim: the session never started, so it must not hold the ceiling up.
            self.depth_claims.lock().retain(|(claim, _)| *claim != id);
            return Err(e);
        }
        Ok(id)
    }

    /// Releases a claim and shrinks the ring back to the next largest one.
    ///
    /// Only the tail is dropped, and only slots the converter could already overwrite (no submission
    /// reads them, every live cursor has moved past them) — see `Roster::shrink_to`. A slot that
    /// cannot be freed stops the shrink, so the ring stays dense and no session keeps reading a slot
    /// that is gone.
    pub fn release_depth(&self, id: u64) {
        {
            let mut claims = self.depth_claims.lock();
            let before = claims.len();
            claims.retain(|(claim, _)| *claim != id);
            if claims.len() == before {
                return; // already released (a double shutdown must not lower the ceiling)
            }
        }
        let want = crate::desired_depth(&self.depth_claims.lock());
        let mut ring = self.slots.lock();
        let min_cursor = ring.roster.min_cursor();
        let dropped = ring.roster.shrink_to(want, min_cursor);
        if dropped > 0 {
            let keep = ring.slots.len().saturating_sub(dropped);
            ring.slots.truncate(keep);
            log::info!(
                "GPU conversion ring: released a depth claim; dropped {dropped} slot(s), {keep} left \
                 ({} MB) and kept the rest for the sessions still reading them",
                (keep as u64 * self.key.bytes_per_frame()) / (1024 * 1024)
            );
        }
    }

    /// Grow the ring to `depth` (never shrinks; [`Self::release_depth`] does that).
    fn grow_to(&self, depth: usize) -> anyhow::Result<()> {
        let mut ring = self.slots.lock();
        if ring.roster.len() >= depth {
            return Ok(());
        }
        let extra = create_slots(&self.device, self.key, depth - ring.roster.len())?;
        let added = extra.len();
        for slot in extra {
            ring.slots.push(slot);
        }
        ring.roster.ensure(depth);
        self.slot_allocations.fetch_add(1, Ordering::Relaxed);
        log::debug!(
            "GPU conversion ring: grew to {} slot(s) (+{added}, {} MB)",
            ring.roster.len(),
            (ring.roster.len() as u64 * self.key.bytes_per_frame()) / (1024 * 1024)
        );
        Ok(())
    }

    /// The NV12 slots allocated over this ring's lifetime (grow/shrink bursts). Flat after the
    /// first sessions have joined; a counter a bench can show rather than infer.
    pub fn slot_allocations(&self) -> u64 {
        self.slot_allocations.load(Ordering::Relaxed)
    }

    /// The shared BGRA slot textures, for the renderer to wrap and copy into.
    pub fn bg_resources(&self) -> Vec<ID3D12Resource> {
        self.bg.lock().opened.clone()
    }

    /// The fence the renderer's queue must signal (with [`Pending::value`]) after its copy.
    pub fn ready_fence(&self) -> ID3D12Fence {
        self.ready.clone()
    }

    /// The fence that says a frame has been converted (or dropped).
    pub fn resolved_fence(&self) -> ID3D12Fence {
        self.resolved.clone()
    }

    /// The next BGRA slot to fill, or `None` when the converter is behind.
    pub fn begin(&self) -> Option<Pending> {
        // SAFETY: reading a fence's completed value is always allowed.
        let done = unsafe { self.free.GetCompletedValue() };
        let mut bg = self.bg.lock();
        let Some(slot) = (0..BGRA_SLOTS)
            .map(|k| (bg.next + k) % BGRA_SLOTS)
            .find(|&s| bg.last_use[s] <= done)
        else {
            self.stalled.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        bg.next = (slot + 1) % BGRA_SLOTS;
        let value = self.next_value.fetch_add(1, Ordering::SeqCst) + 1;
        Some(Pending { slot, value })
    }

    /// The copy (or D1-B compose) for `p` has been submitted. Queues the group's one conversion.
    ///
    /// Must run after the queue submit that signals [`Self::ready_fence`]: the converter waits on
    /// that fence, but the job is only created once the copy is in the queue.
    ///
    /// Must only be called when **every live session accepted** the frame (see
    /// [`crate::encoder::GpuEncoder::feed`]). A value no session will ever acquire has to be
    /// [`Self::discard`]ed instead: it is ahead of every cursor, so its slot could never be claimed
    /// again and the ring would stop converting for good.
    pub fn convert(&self, p: Pending, pts: u64) {
        debug_assert!(
            {
                let min = self.min_cursor();
                // `u64::MAX` means no live session: `claim` then accepts any slot, so publishing
                // cannot pin the ring.
                min == u64::MAX || min <= p.value
            },
            "frame {} is past every live session's cursor: no session can acquire it, so its NV12 \
             slot would stay pinned (publish only a value a session accepted)",
            p.value
        );
        {
            let mut bg = self.bg.lock();
            bg.last_use[p.slot] = p.value;
        }
        if self
            .jobs
            .send(Job::Convert {
                bgra: p.slot,
                value: p.value,
                pts,
            })
            .is_err()
        {
            log::error!(
                "GPU conversion ring: converter stopped; frame {} will not be encoded",
                p.value
            );
        }
    }

    /// Releases a frame no live session accepted instead of converting it (F1).
    ///
    /// [`Self::begin`] hands out a value and the renderer copies the canvas into its BGRA slot. If
    /// no session takes that frame (its job queue was full), nothing will ever `acquire` the NV12
    /// slot the converter would write: the value is *ahead* of every cursor, so `Roster::claim`
    /// refuses its slot forever (`refs == 0` but `value >= min_cursor`) and the
    /// ring stops converting — the 2026-12 1080p60 wedge. Discarding keeps the frame out of the
    /// ring entirely.
    ///
    /// Queued on the conversion thread like [`Self::convert`] so the shared fence values stay in
    /// value order. The converter waits for this frame's canvas copy (the BGRA slot may only be
    /// reused once the copy that writes it has landed) and signals `resolved`/`free` without
    /// publishing a picture. Sessions that did accept the frame see no slot and repeat.
    pub fn discard(&self, p: Pending) {
        debug_assert!(
            self.slots.lock().roster.find(p.value).is_none(),
            "frame {} was published before it was discarded",
            p.value
        );
        {
            let mut bg = self.bg.lock();
            bg.last_use[p.slot] = p.value;
        }
        self.feed_refused.fetch_add(1, Ordering::Relaxed);
        if self.jobs.send(Job::Discard { value: p.value }).is_err() {
            log::error!(
                "GPU conversion ring: converter stopped; frame {} discarded but its BGRA slot will not be reused",
                p.value
            );
        }
    }

    /// Registers a new session and returns its cursor. Frame values already handed out are past it,
    /// so a late joiner does not hold the ring's older slots.
    pub fn join_cursor(&self) -> Arc<Cursor> {
        let reached = self.next_value.load(Ordering::SeqCst) + 1;
        let cursor = Arc::new(Cursor::new(reached));
        self.slots.lock().roster.join(Arc::clone(&cursor));
        cursor
    }

    /// The NT handle a session opens slot `slot` with, and which texture that is. A
    /// session must re-open a slot when the number it cached is another: a freed slot re-created at
    /// the same index is a different texture (E9).
    pub fn slot_handle(&self, slot: usize) -> Option<(HANDLE, u64)> {
        let ring = self.slots.lock();
        let born = ring.roster.born(slot)?;
        ring.slots
            .get(slot)
            .map(|s| (HANDLE(s.handle as *mut core::ffi::c_void), born))
    }

    /// The ring's own texture for a slot (the conversion side; sessions open the handle instead).
    fn slot_texture(&self, slot: usize) -> Option<ID3D11Texture2D> {
        self.slots.lock().slots.get(slot).map(|s| s.texture.clone())
    }

    /// Which texture `slot` is right now (see [`SlotState::born`]).
    fn slot_born(&self, slot: usize) -> Option<u64> {
        self.slots.lock().roster.born(slot)
    }

    /// A slot holding frame `value`, or `None` when that frame was dropped.
    pub fn find_slot(&self, value: u64) -> Option<usize> {
        self.slots.lock().roster.find(value)
    }

    /// A session is about to read `slot`: one reference per submission that will use it.
    pub fn acquire(&self, slot: usize) {
        self.slots.lock().roster.acquire(slot);
    }

    /// A session's submission using `slot` has been collected.
    pub fn release(&self, slot: usize) {
        self.slots.lock().roster.release(slot);
    }

    /// `VideoProcessorBlt` calls that wrote a slot (work counter).
    pub fn conversions(&self) -> u64 {
        self.conversions.load(Ordering::Relaxed)
    }

    /// Frames resolved without a picture because no slot was free (work counter).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Frames the render thread left out because every BGRA slot was still being converted (work).
    pub fn stalled(&self) -> u64 {
        self.stalled.load(Ordering::Relaxed)
    }

    /// Frames discarded because no live session accepted them: their job queues were full (or the
    /// encoder had stopped). A refused frame is *not* converted, so it cannot pin its NV12 slot.
    pub fn feed_refused(&self) -> u64 {
        self.feed_refused.load(Ordering::Relaxed)
    }

    fn min_cursor(&self) -> u64 {
        self.slots.lock().roster.min_cursor()
    }

    /// The slot the converter may overwrite for `value`: no reader, no other conversion, and every
    /// live session is past the picture it holds.
    fn claim_slot(&self, min_cursor: u64) -> Option<usize> {
        let mut ring = self.slots.lock();
        ring.roster.claim(min_cursor)
    }

    /// Gives back a claim whose conversion failed before publishing (E9).
    fn abandon_claim(&self, slot: usize) {
        self.slots.lock().roster.abandon(slot);
    }

    fn publish(&self, slot: usize, value: u64) {
        self.slots.lock().roster.publish(slot, value);
    }
}

impl Drop for Conversions {
    fn drop(&mut self) {
        // The converter holds only a `Weak`, so this drop only runs once no session and no
        // compositor holds the ring. Stop it and wait for its last blit to finish.
        let _ = self.jobs.send(Job::Stop);
        if let Some(handle) = self.thread.lock().take() {
            let _ = handle.join();
        }
    }
}

/// Moves the converter (raw handles included) to its own thread.
struct SendBox<T>(T);
// SAFETY: the converter is created on the caller's thread, then moved to exactly one thread and
// never touched elsewhere; its COM objects are free-threaded.
unsafe impl<T> Send for SendBox<T> {}

fn run_converter(boxed: SendBox<Converter>, rx: Receiver<Job>) {
    let SendBox(mut converter) = boxed;
    converter.run(rx);
}

/// The conversion thread. Owns the immediate D3D11 context (a video processor blit is not legal on
/// a deferred context) and the lazily created output views of the NV12 ring.
struct Converter {
    ring: Weak<Conversions>,
    context: ID3D11DeviceContext,
    context4: ID3D11DeviceContext4,
    vdev: ID3D11VideoDevice,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vctx: ID3D11VideoContext1,
    vp: ID3D11VideoProcessor,
    in_views: Vec<ID3D11VideoProcessorInputView>,
    /// Index-aligned with the ring's slots; created on first use because the ring can grow.
    /// With the texture each belongs to ([`SlotState::born`]): the ring can also shrink and grow
    /// again, and the old view would write to a texture nobody reads.
    out_views: Vec<Option<(u64, ID3D11VideoProcessorOutputView)>>,
    ready11: ID3D11Fence,
    free11: ID3D11Fence,
    resolved11: ID3D11Fence,
    wait_event: HANDLE,
    settle: Option<crate::settle::Source>,
    _device: ID3D11Device,
}

impl Converter {
    fn run(&mut self, rx: Receiver<Job>) {
        for job in rx {
            match job {
                Job::Convert { bgra, value, pts } => {
                    if let Err(e) = self.convert(bgra, value) {
                        log::error!("GPU conversion (frame {pts}): {e:#}");
                        // Resolve the frame anyway: sessions must never wait forever on a hole.
                        if let Some(ring) = self.ring.upgrade() {
                            ring.dropped.fetch_add(1, Ordering::Relaxed);
                        }
                        self.resolve(value);
                    }
                }
                Job::Discard { value } => self.discard(value),
                Job::Stop => break,
            }
        }
    }

    fn convert(&mut self, bgra: usize, value: u64) -> anyhow::Result<()> {
        let ring = self
            .ring
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("conversion ring went away"))?;
        // 1. The canvas copy for this frame is in the D3D12 queue; wait for it on the GPU timeline.
        // SAFETY: the fence is live and belongs to this device.
        unsafe { self.context4.Wait(&self.ready11, value)? };
        // 2. Find a slot no session reads and every session has moved past. Bounded: see SLOT_WAIT.
        let deadline = Instant::now() + SLOT_WAIT;
        let mut min_cursor = ring.min_cursor();
        let slot = loop {
            if let Some(slot) = ring.claim_slot(min_cursor) {
                break Some(slot);
            }
            if Instant::now() >= deadline {
                break None;
            }
            min_cursor = ring.min_cursor();
            std::thread::sleep(Duration::from_millis(1));
        };
        let Some(slot) = slot else {
            ring.dropped.fetch_add(1, Ordering::Relaxed);
            log::warn!(
                "GPU conversion ring: no NV12 slot free for frame {value}; repeating the last picture"
            );
            self.resolve(value);
            return Ok(());
        };
        let out = match self.output_view(&ring, slot) {
            Ok(view) => view,
            Err(e) => {
                ring.abandon_claim(slot);
                return Err(e);
            }
        };
        // 3. One conversion for the whole group.
        // Test-only (`FERROUS_SKIP_VP_BLIT=1`): skip the video-processor conversion while keeping the
        // whole hand-off (publish, signals, NVENC submit). The recording repeats stale pictures, which
        // is fine for attribution - it isolates what the D3D11 video processor itself costs the 3D
        // engine. Never set in normal use.
        static SKIP_VP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let skip_vp = *SKIP_VP.get_or_init(|| {
            std::env::var("FERROUS_SKIP_VP_BLIT").is_ok_and(|v| !v.is_empty() && v != "0")
        });
        if !skip_vp {
            // SAFETY: the stream struct's view is released right after the call.
            let result = unsafe {
                let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                    Enable: true.into(),
                    pInputSurface: ManuallyDrop::new(Some(self.in_views[bgra].clone())),
                    ..Default::default()
                };
                let streams = [stream];
                let result = self.vctx.VideoProcessorBlt(&self.vp, &out, 0, &streams);
                let [mut stream] = streams;
                ManuallyDrop::drop(&mut stream.pInputSurface);
                result
            };
            if let Err(e) = result {
                // Nothing was published: the slot must not stay reserved for this frame.
                ring.abandon_claim(slot);
                return Err(e.into());
            }
        }
        // 4. Publish, then signal: sessions see the fence only after the picture is in the slot.
        ring.publish(slot, value);
        unsafe {
            self.context4.Signal(&self.resolved11, value)?;
            // The BGRA slot may be overwritten once the conversion above has run.
            self.context4.Signal(&self.free11, value)?;
        }
        // A Flush() per frame forces the D3D11 queue to be submitted on every conversion. Test-only
        // switch so its cost can be measured: `FERROUS_NO_VP_FLUSH=1` leaves the signals queued (the
        // next blit or the session's own submission still drains them).
        static FLUSH_OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let flush_off = *FLUSH_OFF.get_or_init(|| {
            std::env::var("FERROUS_NO_VP_FLUSH").is_ok_and(|v| !v.is_empty() && v != "0")
        });
        if !flush_off {
            unsafe { self.context.Flush() };
        }
        if let Some(settle) = &mut self.settle {
            settle.done();
        }
        ring.conversions.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Releases a frame no session accepted, without publishing a picture.
    ///
    /// Waits for the frame's canvas copy on the same fence a conversion would: `free` tells the
    /// render thread the BGRA slot may be overwritten, so it must not be signalled before the copy
    /// that writes the slot has landed. The `resolved` signal unblocks any session that did accept
    /// the frame; it then finds no slot and repeats its last picture.
    fn discard(&mut self, value: u64) {
        // SAFETY: the fence is live and belongs to this device; this is a GPU-side wait queued on
        // this thread's own context, exactly like `convert`'s.
        if let Err(e) = unsafe { self.context4.Wait(&self.ready11, value) } {
            log::error!(
                "GPU conversion ring: discard of frame {value} could not wait for its copy: {e:#}"
            );
        }
        self.resolve(value);
    }

    /// Unblocks every session waiting on `value` without a picture.
    fn resolve(&self, value: u64) {
        // SAFETY: signals are queued on this thread's own context.
        unsafe {
            let _ = self.context4.Signal(&self.resolved11, value);
            let _ = self.context4.Signal(&self.free11, value);
        }
        unsafe { self.context.Flush() };
    }

    fn output_view(
        &mut self,
        ring: &Conversions,
        slot: usize,
    ) -> anyhow::Result<ID3D11VideoProcessorOutputView> {
        if self.out_views.len() <= slot {
            self.out_views.resize_with(slot + 1, || None);
        }
        // The slot is claimed, so it cannot be replaced while this runs.
        let born = ring.slot_born(slot).unwrap_or_default();
        if let Some((of, view)) = &self.out_views[slot] {
            if *of == born {
                return Ok(view.clone());
            }
        }
        let texture = ring
            .slot_texture(slot)
            .ok_or_else(|| anyhow::anyhow!("no NV12 texture for slot {slot}"))?;
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut view = None;
        // SAFETY: the enumerator and the texture belong to this device.
        unsafe {
            self.vdev.CreateVideoProcessorOutputView(
                &texture,
                &self.vp_enum,
                &desc,
                Some(&mut view),
            )?
        };
        let view = view.ok_or_else(|| anyhow::anyhow!("no video processor output view"))?;
        self.out_views[slot] = Some((born, view.clone()));
        Ok(view)
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        let _ = self.wait_event;
        // SAFETY: the event handle was created by this module and is closed once.
        unsafe {
            let _ = CloseHandle(self.wait_event);
        }
    }
}

/// Creates `count` NV12 textures at the key's output size, each with an NT handle a session's own
/// device can open. NVENC's D3D11 path is not safe to drive from two threads on one device, so
/// every session has its own device and the ring is shared through these handles (the same
/// pattern the BGRA canvas slots use towards D3D12).
fn create_slots(
    device: &ID3D11Device,
    key: ConversionKey,
    count: usize,
) -> anyhow::Result<Vec<Slot>> {
    let (w, h) = key.output;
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
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
    };
    let mut slots = Vec::with_capacity(count);
    for _ in 0..count {
        let mut tex: Option<ID3D11Texture2D> = None;
        // SAFETY: `device` is live for the ring's lifetime.
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex))? };
        let texture = tex.ok_or_else(|| anyhow::anyhow!("no NV12 texture"))?;
        // SAFETY: the texture is shareable; the handle is closed with the slot.
        let handle = unsafe {
            texture.cast::<IDXGIResource1>()?.CreateSharedHandle(
                None,
                GENERIC_ALL,
                PCWSTR::null(),
            )?
        };
        slots.push(Slot {
            texture,
            handle: handle.0 as isize,
        });
    }
    Ok(slots)
}

/// A D3D11 device on the compositor's adapter, with video support.
pub(crate) fn create_device(luid: LUID) -> anyhow::Result<(ID3D11Device, ID3D11DeviceContext)> {
    // SAFETY: every COM object is created and returned to the caller, which keeps it alive.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let adapter: IDXGIAdapter = factory.EnumAdapterByLuid(luid)?;
        let mut device = None;
        let mut context = None;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device = device.ok_or_else(|| anyhow::anyhow!("no D3D11 device"))?;
        let context = context.ok_or_else(|| anyhow::anyhow!("no D3D11 context"))?;
        Ok((device, context))
    }
}

/// Opens a fence created on the compositor's D3D12 device on the group's D3D11 device.
fn open_fence(
    device5: &ID3D11Device5,
    d3d12: &ID3D12Device,
    fence: &ID3D12Fence,
) -> anyhow::Result<ID3D11Fence> {
    // SAFETY: the fence is live; the handle is closed after the open.
    unsafe {
        let handle = d3d12.CreateSharedHandle(fence, None, GENERIC_ALL, PCWSTR::null())?;
        let mut opened: Option<ID3D11Fence> = None;
        let result = device5.OpenSharedFence(handle, &mut opened);
        let _ = CloseHandle(handle);
        result?;
        opened.ok_or_else(|| anyhow::anyhow!("couldn't open a shared fence"))
    }
}

/// Waits (with a timeout) for a D3D12 fence to reach `value`, using `event`.
///
/// Returns `true` when the fence reached `value`, `false` on timeout. Called by a session's own
/// thread only.
pub(crate) fn wait_for_fence(fence: &ID3D12Fence, value: u64, event: HANDLE) -> bool {
    // SAFETY: `event` is an auto-reset event owned by the calling session.
    unsafe {
        if fence.GetCompletedValue() >= value {
            return true;
        }
        if fence.SetEventOnCompletion(value, event).is_err() {
            return false;
        }
        WaitForSingleObject(event, FENCE_POLL_MS) == WAIT_OBJECT_0
    }
}

#[cfg(test)]
mod ring_tests {
    use super::{Cursor, Roster};
    use std::sync::Arc;

    /// Adds a session whose cursor is at `reached` (the next frame it will handle).
    fn join(r: &mut Roster, reached: u64) -> Arc<Cursor> {
        let cursor = Arc::new(Cursor::new(reached));
        r.join(Arc::clone(&cursor));
        cursor
    }

    #[test]
    fn a_fresh_ring_publishes_one_slot_per_frame() {
        let mut r = Roster::new(3);
        r.publish(0, 1);
        assert_eq!(r.find(1), Some(0));
        r.publish(1, 2);
        assert_eq!(r.find(2), Some(1)); // A value lives on exactly one slot, and an unwritten slot holds none.
        assert_eq!(r.slots.iter().filter(|s| s.value == 2).count(), 1);
        assert_eq!(r.find(3), None);
    }

    /// Growing used to mark every slot as replaced, and a session with one of them in the encoder
    /// ended there: a Link stopped for a second in the middle of a game.
    #[test]
    fn growing_replaces_nothing_and_a_slot_made_again_is_a_new_one() {
        let mut r = Roster::new(3);
        let before: Vec<_> = (0..3).map(|i| r.born(i)).collect();
        r.ensure(6);
        assert_eq!((0..3).map(|i| r.born(i)).collect::<Vec<_>>(), before);
        let fourth = r.born(3);
        assert_eq!(r.shrink_to(3, u64::MAX), 3);
        assert_eq!(r.born(3), None);
        r.ensure(6);
        assert!(r.born(3).is_some());
        assert_ne!(r.born(3), fourth, "another texture at the same index");
        assert_eq!((0..3).map(|i| r.born(i)).collect::<Vec<_>>(), before);
    }

    #[test]
    fn two_sessions_reading_a_slot_keep_it_until_both_release() {
        let mut r = Roster::new(2);
        let _a = join(&mut r, 2);
        let _b = join(&mut r, 2);
        r.publish(0, 1);
        r.acquire(0); // session A submits a picture that reads frame 1
        r.acquire(0); // session B does too
        assert_eq!(r.release(0), 1, "A collected; B still reads the slot");
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(1),
            "only the never-written slot may be reused"
        );
        assert_eq!(r.release(0), 0, "B collected");
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(0),
            "both sessions read it and moved on: writable again"
        );
    }

    #[test]
    fn a_slot_is_not_rewritten_before_every_session_has_moved_on() {
        // A one-slot ring makes the point sharp: there is nowhere else to write.
        let mut r = Roster::new(1);
        let a = join(&mut r, 1);
        let b = join(&mut r, 1);
        r.publish(0, 1);
        r.acquire(0);
        r.acquire(0);
        r.release(0);
        r.release(0);
        assert_eq!(
            r.claim(r.min_cursor()),
            None,
            "a session may still repeat frame 1; rewriting it would tear that repeat"
        );
        a.reach(2);
        assert_eq!(
            r.claim(r.min_cursor()),
            None,
            "B is still on frame 1 (its last picture)"
        );
        b.reach(2);
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(0),
            "every session moved on and nobody reads it"
        );
    }

    #[test]
    fn the_last_picture_is_never_rewritten_under_a_repeat() {
        // The session acquired frame 9 and may repeat it at any tick, forever, with no in-flight
        // submission: the slot must still not be claimed for frame 10.
        let mut r = Roster::new(2);
        let a = join(&mut r, 1);
        r.publish(0, 9);
        r.acquire(0);
        a.reach(9);
        r.release(0); // the picture was collected; only the repeat may read it now
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(1),
            "the fresh slot is used instead of the repeat's picture"
        );
        assert_eq!(r.find(9), Some(0), "frame 9 is still there for the repeat");
    }

    #[test]
    fn a_finished_session_does_not_pin_the_ring() {
        let mut r = Roster::new(1);
        let a = join(&mut r, 1);
        let b = join(&mut r, 1);
        r.publish(0, 1);
        a.reach(2);
        assert_eq!(r.claim(r.min_cursor()), None, "B still holds frame 1");
        b.finish();
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(0),
            "a detached session must not stall the group"
        );
    }

    #[test]
    fn a_session_joining_late_does_not_hold_frames_it_never_saw() {
        let mut r = Roster::new(2);
        r.publish(0, 1);
        r.publish(1, 2);
        // `join_cursor` starts a joiner after every value already handed out (here: 3).
        let _c = join(&mut r, 3);
        assert_eq!(r.min_cursor(), 3);
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(0),
            "frame 1 predates the joiner"
        );
    }

    #[test]
    fn the_minimum_ignores_finished_cursors() {
        let mut r = Roster::new(2);
        let a = join(&mut r, 5);
        let b = join(&mut r, 2);
        assert_eq!(r.min_cursor(), 2);
        a.finish();
        assert_eq!(r.min_cursor(), 2);
        b.finish();
        assert_eq!(
            r.min_cursor(),
            u64::MAX,
            "no live session constrains the ring"
        );
        assert_eq!(r.claim(u64::MAX), Some(0));
    }

    #[test]
    fn the_roster_grows_without_losing_state() {
        let mut r = Roster::new(2);
        r.publish(0, 7);
        r.ensure(5);
        assert_eq!(r.len(), 5);
        assert_eq!(r.find(7), Some(0));
        assert_eq!(r.slots[4].value, 0);
    }

    /// The F1 wedge in bookkeeping form. Depth 2, one session that acquired frame 1 (so its cursor
    /// stays on it for repeats, by design). Frame 3 was converted and published even though the
    /// session's full job queue refused it, so no session ever acquires it: its value is *ahead* of
    /// the cursor, and `claim` needs `value < min_cursor`. Both slots are then unclaimable forever.
    #[test]
    fn a_picture_no_session_ever_acquires_pins_a_two_slot_ring() {
        let mut r = Roster::new(2);
        let a = join(&mut r, 1);
        r.publish(0, 1);
        r.acquire(0);
        a.reach(1);
        r.release(0);
        // The orphan: slot 1 holds frame 3, which the session never accepted.
        r.publish(1, 3);
        for _ in 0..8 {
            // The cursor never moves (nothing newer was fed to it), so the failure is permanent.
            assert_eq!(
                r.claim(r.min_cursor()),
                None,
                "frame 1 is held by the cursor and frame 3 is past it: nothing is claimable"
            );
        }
    }

    /// The same pressure with F1's sequence: the refused frame is discarded, so its value never
    /// enters the ring and the unused slot stays claimable. The next accepted frame converts.
    #[test]
    fn a_refused_frame_is_never_published_and_the_ring_keeps_converting() {
        let mut r = Roster::new(2);
        let a = join(&mut r, 1);
        r.publish(0, 1);
        r.acquire(0);
        a.reach(1);
        r.release(0);
        // `discard(frame 3)` only releases the BGRA slot: it does not publish an NV12 value here.
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(1),
            "the slot the refused frame would have used is still free"
        );
        // The next frame a session accepts converts into it.
        r.publish(1, 4);
        assert_eq!(r.find(4), Some(1));
        assert_eq!(
            r.claim(r.min_cursor()),
            None,
            "both slots now hold pictures"
        );
        r.acquire(1);
        a.reach(4);
        r.release(1);
        assert_eq!(
            r.claim(r.min_cursor()),
            Some(0),
            "the session moved on: the ring can reuse frame 1's slot"
        );
    }

    // --- E9: the depth rule and the shrink ---

    /// The ring is as deep as its **deepest** claim, not their sum. A recording with look-ahead 8
    /// joining a live stream with depth 2 raises the ring to 8; the stream leaving does not lower it,
    /// the recording leaving does.
    #[test]
    fn the_ring_is_as_deep_as_the_deepest_claim_not_their_sum() {
        assert_eq!(
            crate::desired_depth(&[]),
            crate::MIN_INPUT_POOL,
            "an empty group still has the floor"
        );
        assert_eq!(
            crate::desired_depth(&[(1, 2), (2, 8), (3, 2)]),
            8,
            "three sessions asking for 2+8+2 do not need 12 slots, one deep pipeline needs 8"
        );
        assert_eq!(crate::desired_depth(&[(1, 8), (2, 8)]), 8);
        assert_eq!(crate::desired_depth(&[(1, 1)]), crate::MIN_INPUT_POOL);
    }

    /// The shrink rule is the converter's own claim rule, applied to the tail only: it frees what no
    /// submission reads and every live cursor has passed, and it stops at the first slot that is
    /// still needed (so indices stay dense instead of leaving a hole).
    #[test]
    fn a_shrink_stops_at_a_slot_a_session_can_still_read() {
        let mut r = Roster::new(6);
        let a = join(&mut r, 1);
        for slot in 0..6 {
            r.publish(slot, slot as u64 + 1);
        }
        let min = r.min_cursor();
        assert_eq!(
            r.shrink_to(3, min),
            0,
            "the tail picture (6) is ahead of the cursor, so nothing can be freed"
        );
        assert_eq!(r.len(), 6);
        a.reach(7); // past every picture
        let min = r.min_cursor();
        assert_eq!(r.shrink_to(3, min), 3);
        assert_eq!(r.len(), 3, "back to the depth the next claim asks for");
        assert_eq!(
            r.claim(min),
            Some(0),
            "the surviving slots are still claimable, in order"
        );
        assert_eq!(
            r.shrink_to(0, min),
            0,
            "a shrink never goes below MIN_INPUT_POOL"
        );
    }

    /// The converter reserves the slot it picked, in the same lock, so a shrink that runs between
    /// the choice and the blit cannot free the texture underneath it (E9).
    #[test]
    fn the_converter_reserves_the_slot_it_is_writing() {
        let mut r = Roster::new(5);
        let a = join(&mut r, 5);
        // Four slots are read by submissions; the fifth has never been written.
        for slot in 0..4 {
            r.acquire(slot);
        }
        let tail = r.claim(r.min_cursor()).expect("the free tail");
        assert_eq!(tail, 4, "the only claimable slot is the tail");
        assert_eq!(
            r.claim(r.min_cursor()),
            None,
            "a reserved slot is not handed out twice"
        );
        assert_eq!(
            r.shrink_to(4, r.min_cursor()),
            0,
            "a slot the converter is writing is never freed"
        );
        // The conversion failed before publishing: the claim is given back, not left pinning the
        // ring.
        r.abandon(4);
        assert_eq!(r.shrink_to(4, r.min_cursor()), 1);
        assert_eq!(r.len(), 4);
        // Publishing clears the reservation too, so the slot can be claimed and freed later.
        a.reach(10);
        r.release(3);
        let at = r.claim(r.min_cursor()).expect("slot 3 is free now");
        assert_eq!(at, 3);
        r.publish(3, 9);
        assert_eq!(
            r.shrink_to(3, r.min_cursor()),
            1,
            "the published slot is the tail"
        );
        assert_eq!(r.len(), 3);
    }
}
