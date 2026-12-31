//! Shareable D3D12 canvases for the Qt preview.
//!
//! wgpu's DX12 backend creates its textures with `D3D12_HEAP_FLAG_NONE`, so they have no NT
//! shared handle and cannot be exported. The engine therefore allocates the textures itself on
//! wgpu's own `ID3D12Device`, exports handles, and wraps the same resources as wgpu render
//! targets with `create_texture_from_hal`. This is the integration shape proven in
//! `qt-wgpu-share-spike/`:
//!
//! * heap `D3D12_HEAP_FLAG_SHARED`,
//! * resource `ALLOW_RENDER_TARGET | ALLOW_SIMULTANEOUS_ACCESS`,
//! * initial state `COMMON` (wgpu is told `UNINITIALIZED`, so it emits the first
//!   `COMMON -> RENDER_TARGET` barrier),
//! * one shared fence **per consumer** per ring slot, with the same two values per published
//!   frame: the producer signals `signal_value` on every consumer's fence after the submit that
//!   wrote the slot, and consumer `k` signals `free_value = signal_value + 1` on its own fence
//!   after its sampling commands are submitted. The producer waits for `free_value` on the fences
//!   of the consumers that acquired a slot before overwriting it. At one consumer (`N = 1`, every
//!   ring today) this is exactly the single-fence protocol it replaces: each fence has one writer
//!   and the odd/even sequence is unchanged, so a fence value never moves backwards even when two
//!   consumers finish out of order.
//!
//! The ring texture is created with `RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC | COPY_DST`
//! so either hand-off shape is legal: the current damage-tile path uses a render-pass blit, and
//! a direct texel copy into a slot is also permitted.
//!
//! `ALLOW_SIMULTANEOUS_ACCESS` lets the D3D11/Qt device read the texture and makes D3D12
//! implicitly promote `COMMON -> RENDER_TARGET` (and decay back to `COMMON` when the GPU work
//! finishes). There is no `D3D12_HEAP_FLAG_ALLOW_SIMULTANEOUS_ACCESS`; the flag is a resource
//! flag.
//!
//! The ring is **off by default**. Normal previews keep using the private canvas unless the engine
//! is told to enable the shared canvas (`FERROUS_SHARED_CANVAS=1` or the FFI enable call).

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// Texture formats the Qt consumer can import. The engine canvas is BGRA8 today; RGBA16F is
/// reserved for an HDR canvas and is rejected until the compositor renders in that format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SharedPreviewFormat {
    Bgra8,
    Rgba16F,
}

impl SharedPreviewFormat {
    /// DXGI format code published through the C ABI (`0`/`1` mean BGRA8 there).
    pub fn code(self) -> u32 {
        match self {
            SharedPreviewFormat::Bgra8 => 1,
            SharedPreviewFormat::Rgba16F => 2,
        }
    }

    /// The wgpu texture format for this format.
    pub fn wgpu(self) -> wgpu::TextureFormat {
        match self {
            SharedPreviewFormat::Bgra8 => wgpu::TextureFormat::Bgra8Unorm,
            SharedPreviewFormat::Rgba16F => wgpu::TextureFormat::Rgba16Float,
        }
    }

    /// Bytes per pixel.
    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            SharedPreviewFormat::Bgra8 => 4,
            SharedPreviewFormat::Rgba16F => 8,
        }
    }

    /// Short label ("BGRA8" or "RGBA16F").
    pub fn label(self) -> &'static str {
        match self {
            SharedPreviewFormat::Bgra8 => "BGRA8",
            SharedPreviewFormat::Rgba16F => "RGBA16F",
        }
    }
}

/// Most consumers one target's ring can serve (four windows showing the same canvas).
pub const MAX_CONSUMERS: usize = 4;

/// Reference count for one published generation. The engine's acquire/release calls move this
/// count; the compositor keeps a retired ring alive while a consumer may still sample it after a
/// resize or format switch.
///
/// Two counts: `users` pins the generation (the engine's publication hold plus every consumer),
/// and `consumers` counts only the external leases. A target composes only while a consumer holds
/// it (`consumers > 0`), so a published-but-unopened ring costs nothing.
#[derive(Clone, Debug, Default)]
pub struct SharedPreviewLifetime {
    users: Arc<AtomicUsize>,
    consumers: Arc<AtomicUsize>,
}

impl SharedPreviewLifetime {
    /// A generation hold (the engine's publication), not a consumer lease.
    pub fn acquire(&self) {
        self.users.fetch_add(1, Ordering::AcqRel);
    }

    /// An external lease: the shell acquired the generation for a window.
    pub fn consumer_acquire(&self) {
        self.users.fetch_add(1, Ordering::AcqRel);
        self.consumers.fetch_add(1, Ordering::AcqRel);
    }

    /// Ends one external lease.
    pub fn consumer_release(&self) {
        let mut current = self.consumers.load(Ordering::Acquire);
        loop {
            if current == 0 {
                break;
            }
            match self.consumers.compare_exchange_weak(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => current = observed,
            }
        }
        self.release();
    }

    /// External leases currently held (0 = nobody displays this target).
    pub fn consumers(&self) -> usize {
        self.consumers.load(Ordering::Acquire)
    }

    /// Releases one lease on this target.
    pub fn release(&self) {
        let mut current = self.users.load(Ordering::Acquire);
        loop {
            if current == 0 {
                return;
            }
            match self.users.compare_exchange_weak(
                current,
                current - 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(observed) => current = observed,
            }
        }
    }

    /// Whether any lease is held.
    pub fn in_use(&self) -> bool {
        self.users.load(Ordering::Acquire) > 0
    }

    /// Number of leases held.
    pub fn users(&self) -> usize {
        self.users.load(Ordering::Acquire)
    }
}

/// One frame slot published for the Qt shell. The handles are borrowed NT handles owned by the
/// compositor: the consumer must duplicate them if it wants to keep them past the generation, and
/// must never close these values.
#[derive(Clone, Debug)]
pub struct SharedPreview {
    /// Changes only when the ring is recreated (resize, format switch, shared mode re-enabled).
    pub generation: u64,
    /// Ring slot index, `0..ring_size`.
    pub slot: u32,
    pub ring_size: u32,
    pub width: u32,
    pub height: u32,
    pub format: SharedPreviewFormat,
    /// NT texture handle (`ID3D12Device::CreateSharedHandle`).
    pub handle: usize,
    /// Which consumer this acquire owns (`0` at one consumer).
    pub consumer_index: u32,
    /// How many consumers this generation serves (`1..=4`).
    pub consumers: u32,
    /// Consumer 0's fence handle: the value an older shell opens. Equal to `fence_handles[0]`.
    pub fence_handle: usize,
    /// Every consumer's fence handle, in consumer order (`consumers` entries).
    pub fence_handles: Vec<usize>,
    /// Adapter LUID of the producing device. The consumer must open the handles on this adapter.
    pub luid: i64,
    /// Monotonic value the producer signalled after submitting this frame. Per slot the values
    /// are `1, 3, 5, ...`.
    pub signal_value: u64,
    /// Value this consumer must signal after it has submitted its sampling commands. Always
    /// `signal_value + 1`; the producer waits for it before reusing the slot. Per slot the values
    /// are `2, 4, 6, ...`.
    pub free_value: u64,
    /// Producer frame counter, for diagnostics.
    pub serial: u64,
    /// Keeps the generation (and any retired ring) alive until the consumer releases it.
    pub lifetime: SharedPreviewLifetime,
    /// Highest signal value handed to this consumer by an acquire; the producer only waits for
    /// the consumer when it actually happened (a slot that was never acquired can be overwritten).
    pub slot_acquired: Arc<AtomicU64>,
    /// Every consumer's acquire counter, so [`SharedPreview::for_consumer`] can hand out another
    /// consumer's view of the same published frame.
    pub slot_acquired_all: Vec<Arc<AtomicU64>>,
}

impl SharedPreview {
    /// The same published frame as seen by consumer `index` (its fence and its acquire counter).
    /// `None` when the ring does not serve that many consumers.
    pub fn for_consumer(&self, index: u32) -> Option<SharedPreview> {
        let i = index as usize;
        if i >= self.consumers as usize || i >= self.fence_handles.len() {
            return None;
        }
        let mut view = self.clone();
        view.consumer_index = index;
        view.fence_handle = self.fence_handles[i];
        view.slot_acquired = self.slot_acquired_all[i].clone();
        Some(view)
    }
}

/// Pick the next ring slot and whether the producer must stage a fence wait before writing it.
///
/// A slot is free when it has never been submitted (`signal == 0`) or when no consumer still holds
/// it. "Held" is per slot and already accounts for the consumer count: true when any consumer that
/// acquired the slot's last frame has not signalled that frame's `free` value yet (or when a slot
/// that was handed out has never been signalled free at all). If no slot is free the producer
/// picks the round-robin slot and stages GPU waits on the fences of the consumers that hold it,
/// which applies back-pressure without blocking the CPU.
///
/// The comparison is with `free`, never with `signal`: after a consumer's `Wait(signal)` the fence
/// is at `signal`, so using `signal` would let the producer overwrite a texture the consumer is
/// still sampling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotChoice {
    index: usize,
    wait: bool,
}

fn choose_slot(signals: &[u64], held: &[bool], next: usize) -> SlotChoice {
    let len = signals.len();
    debug_assert!(held.len() == len);
    for offset in 0..len {
        let index = (next + offset) % len;
        if signals[index] == 0 || !held[index] {
            return SlotChoice { index, wait: false };
        }
    }
    SlotChoice {
        index: next % len,
        wait: true,
    }
}

// ---------------------------------------------------------------------------
// Windows / D3D12 implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod dx12 {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use anyhow::{bail, Context, Result};
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, LUID};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
    };

    use super::{
        choose_slot, SharedPreview, SharedPreviewFormat, SharedPreviewLifetime, MAX_CONSUMERS,
    };

    /// How many textures the preview ring owns. Three absorbs one late Qt frame plus jitter; a
    /// single texture would serialize the producer and Qt's render thread.
    pub const RING_SIZE: usize = 3;

    fn luid_value(luid: LUID) -> i64 {
        (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart)
    }

    fn dxgi_format(format: SharedPreviewFormat) -> DXGI_FORMAT {
        match format {
            // The engine's canvas only exists as BGRA8 today.
            SharedPreviewFormat::Bgra8 => DXGI_FORMAT_B8G8R8A8_UNORM,
            SharedPreviewFormat::Rgba16F => DXGI_FORMAT_R16G16B16A16_FLOAT,
        }
    }

    /// One shared fence a consumer waits on and signals free. Values are the existing odd/even
    /// sequence; only the producer signals `signal_value` and only that consumer signals
    /// `free_value`, so a fence value never moves backwards even when consumers finish out of
    /// order.
    pub struct SharedFence {
        fence: ID3D12Fence,
        /// NT handle. Owned by this struct and closed on drop.
        pub handle: usize,
    }

    impl SharedFence {
        fn new(raw: &ID3D12Device) -> Result<Self> {
            let fence: ID3D12Fence =
                unsafe { raw.CreateFence(0, D3D12_FENCE_FLAG_SHARED) }.context("CreateFence")?;
            let child: ID3D12DeviceChild = fence.cast()?;
            let handle =
                unsafe { raw.CreateSharedHandle(&child, None, GENERIC_ALL.0, PCWSTR::null()) }
                    .context("CreateSharedHandle(preview fence)")?;
            Ok(Self {
                fence,
                handle: handle.0 as usize,
            })
        }

        /// Stages a signal of the slot fence for the next `queue.submit`. wgpu-hal enqueues it
        /// after the submitted command lists, so the consumer that waits on `value` sees finished
        /// pixels.
        pub fn stage_signal(&self, queue: &wgpu::Queue, value: u64) -> Result<()> {
            let hal = unsafe { queue.as_hal::<wgpu::hal::api::Dx12>() }
                .context("wgpu queue is not Direct3D 12")?;
            hal.add_signal_fence(self.fence.clone(), value);
            Ok(())
        }

        /// Stages a wait on the slot fence before the next `queue.submit`.
        pub fn stage_wait(&self, queue: &wgpu::Queue, value: u64) -> Result<()> {
            let hal = unsafe { queue.as_hal::<wgpu::hal::api::Dx12>() }
                .context("wgpu queue is not Direct3D 12")?;
            hal.add_wait_fence(self.fence.clone(), value);
            Ok(())
        }

        fn completed(&self) -> u64 {
            // SAFETY: a read of the fence's completed value; no ownership moves.
            unsafe { self.fence.GetCompletedValue() }
        }
    }

    impl Drop for SharedFence {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(HANDLE(self.handle as *mut _));
            }
        }
    }

    /// One app-owned, NT-shareable D3D12 texture wrapped as a wgpu render target.
    pub struct SharedCanvas {
        pub texture: wgpu::Texture,
        pub view: wgpu::TextureView,
        /// NT handle. Owned by this struct and closed on drop.
        pub handle: usize,
        pub luid: i64,
        /// The raw resource. wgpu's wrapper does not own it; keeping it alive is required.
        pub _resource: ID3D12Resource,
    }

    impl SharedCanvas {
        /// Creates a shared canvas texture of `size`.
        pub fn new(
            device: &wgpu::Device,
            size: (u32, u32),
            format: SharedPreviewFormat,
        ) -> Result<Self> {
            let (width, height) = size;
            anyhow::ensure!(width > 0 && height > 0, "texture size must be non-zero");
            if format != SharedPreviewFormat::Bgra8 {
                bail!(
                    "shared preview format {} is not supported by the BGRA8 compositor canvas",
                    format.label()
                );
            }

            // The hal device is borrowed only while the resource and handles are created. The
            // resource is a reference-counted COM object, so the guard can be dropped afterwards.
            let (resource, handle, luid) = {
                let hal = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }
                    .context("wgpu device is not Direct3D 12")?;
                let raw = hal.raw_device();
                let luid = luid_value(unsafe { raw.GetAdapterLuid() });

                let heap = D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
                    MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
                    CreationNodeMask: 1,
                    VisibleNodeMask: 1,
                };
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Alignment: 0,
                    Width: u64::from(width),
                    Height: height,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: dxgi_format(format),
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                        | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
                };
                let clear = D3D12_CLEAR_VALUE {
                    Format: dxgi_format(format),
                    Anonymous: D3D12_CLEAR_VALUE_0 {
                        Color: [0.0, 0.0, 0.0, 1.0],
                    },
                };

                let mut resource: Option<ID3D12Resource> = None;
                unsafe {
                    raw.CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_SHARED,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        Some(&clear),
                        &mut resource,
                    )
                }
                .context(
                    "CreateCommittedResource(shared preview) failed; see the D3D12 debug layer",
                )?;
                let resource = resource.context("CreateCommittedResource returned no resource")?;

                let child: ID3D12DeviceChild = resource.cast()?;
                let handle =
                    unsafe { raw.CreateSharedHandle(&child, None, GENERIC_ALL.0, PCWSTR::null()) }
                        .context("CreateSharedHandle(preview texture)")?;

                (resource, handle, luid)
            };

            let wgpu_size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            let desc = wgpu::TextureDescriptor {
                label: Some("shared preview canvas"),
                size: wgpu_size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: format.wgpu(),
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            };

            // SAFETY: the resource was created on this device with exactly the size/format/mip/
            // sample count in `desc`, and it is in COMMON state. We keep our own reference alive.
            let hal_texture = unsafe {
                wgpu::hal::dx12::Device::texture_from_raw(
                    resource.clone(),
                    format.wgpu(),
                    wgpu::TextureDimension::D2,
                    wgpu_size,
                    1,
                    1,
                    None,
                )
            };

            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let texture = unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                    hal_texture,
                    &desc,
                    wgpu::TextureUses::UNINITIALIZED,
                    // The resource was created with `Some(&clear)` above, so its contents are
                    // already valid; marking it cleared keeps wgpu's init tracker from attempting a
                    // lazy clear, which HAL-imported textures refuse (`clear_mode: None`).
                    true,
                )
            };
            if let Some(err) = pollster::block_on(scope.pop()) {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                bail!("wgpu rejected create_texture_from_hal: {err}");
            }

            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            Ok(Self {
                texture,
                view,
                handle: handle.0 as usize,
                luid,
                _resource: resource,
            })
        }
    }

    impl Drop for SharedCanvas {
        fn drop(&mut self) {
            // The D3D12 command lists keep their own references while the GPU is still using the
            // resource, so closing the NT handle and dropping our references is safe.
            unsafe {
                let _ = CloseHandle(HANDLE(self.handle as *mut _));
            }
        }
    }

    struct SharedSlot {
        canvas: SharedCanvas,
        /// One fence per consumer, in consumer order.
        fences: Vec<SharedFence>,
        /// Last value the producer signalled on this slot's fences (odd).
        signal: u64,
        /// Value each consumer must signal after sampling the frame identified by `signal`
        /// (`signal + 1`; even). The next producer reuse waits for it.
        free: u64,
        /// Highest signal value handed to each consumer by `acquire`.
        acquired: Vec<Arc<AtomicU64>>,
    }

    impl SharedSlot {
        /// Whether consumer `k` still holds the slot's last frame.
        fn holds(&self, k: usize) -> bool {
            self.acquired[k].load(Ordering::Acquire) >= self.signal
                && self.fences[k].completed() < self.free
        }

        fn held(&self) -> bool {
            self.signal != 0 && (0..self.fences.len()).any(|k| self.holds(k))
        }
    }

    /// Three shared canvases, a fence per consumer per slot, and monotonic per-slot values.
    ///
    /// For each slot the producer publishes `signal = 1, 3, 5, ...` on every consumer's fence and
    /// asks each consumer for `free = 2, 4, 6, ...`. A slot may be overwritten when it was never
    /// acquired by any consumer, or when every consumer that acquired it has signalled its `free`
    /// value. Otherwise `prepare` stages a wait on the fences of the consumers still holding it,
    /// so the render thread never blocks on a consumer. At one consumer every value is exactly
    /// the single-fence protocol's.
    pub struct SharedCanvasRing {
        slots: Vec<SharedSlot>,
        next: usize,
        generation: u64,
        serial: u64,
        width: u32,
        height: u32,
        format: SharedPreviewFormat,
        luid: i64,
        /// Consumers this generation serves (1..=`MAX_CONSUMERS`); fixed for the ring's life.
        consumers: usize,
        lifetime: SharedPreviewLifetime,
        /// Number of GPU waits staged because every slot was still held by a consumer. Test-only;
        /// used by the shared-preview integration test to prove reuse waits for `free_value`.
        #[cfg(test)]
        waits: u64,
        /// The slot `prepare` last chose and the previous frame's `(signal, free)` pair.
        /// [`Self::guard_before_submit`] re-validates consumer claims against it at submit time.
        pending_guard: Option<(usize, u64, u64)>,
    }

    impl SharedCanvasRing {
        /// Creates a ring of shared canvases of `size`.
        pub fn new(
            device: &wgpu::Device,
            size: (u32, u32),
            format: SharedPreviewFormat,
            generation: u64,
            consumers: usize,
        ) -> Result<Self> {
            let consumers = consumers.clamp(1, MAX_CONSUMERS);
            let raw_fences = {
                let hal = unsafe { device.as_hal::<wgpu::hal::api::Dx12>() }
                    .context("wgpu device is not Direct3D 12")?;
                let raw = hal.raw_device().clone();
                let mut fences = Vec::with_capacity(RING_SIZE * consumers);
                for _ in 0..RING_SIZE * consumers {
                    fences.push(SharedFence::new(&raw)?);
                }
                fences
            };
            let mut fences = raw_fences.into_iter();
            let mut slots = Vec::with_capacity(RING_SIZE);
            for _ in 0..RING_SIZE {
                slots.push(SharedSlot {
                    canvas: SharedCanvas::new(device, size, format)?,
                    fences: (&mut fences).take(consumers).collect(),
                    signal: 0,
                    free: 0,
                    acquired: (0..consumers)
                        .map(|_| Arc::new(AtomicU64::new(0)))
                        .collect(),
                });
            }
            let luid = slots
                .first()
                .map(|s| s.canvas.luid)
                .context("shared preview ring is empty")?;
            Ok(Self {
                slots,
                next: 0,
                generation,
                serial: 0,
                width: size.0,
                height: size.1,
                format,
                luid,
                consumers,
                lifetime: SharedPreviewLifetime::default(),
                #[cfg(test)]
                waits: 0,
                pending_guard: None,
            })
        }

        /// The slot index [`Self::prepare`] will try first.
        pub fn next_index(&self) -> usize {
            self.next
        }

        /// Whether that slot can be written without waiting for a consumer (the condition
        /// `choose_slot` needs for it to pick `next`).
        pub fn next_is_free(&self) -> bool {
            let slot = &self.slots[self.next];
            slot.signal == 0 || !slot.held()
        }

        /// VRAM used by all ring slots.
        pub fn vram_bytes(&self) -> u64 {
            u64::from(self.width)
                * u64::from(self.height)
                * u64::from(self.format.bytes_per_pixel())
                * RING_SIZE as u64
        }

        /// Number of slot-reuse waits staged by [`Self::prepare`] (test instrumentation).
        #[cfg(test)]
        pub(crate) fn wait_count(&self) -> u64 {
            self.waits
        }

        /// Whether the ring's lease is in use.
        pub fn in_use(&self) -> bool {
            self.lifetime.in_use()
        }

        /// A handle on the ring's lease counter (a test stands in for a consumer with it).
        #[cfg(test)]
        pub fn lifetime(&self) -> SharedPreviewLifetime {
            self.lifetime.clone()
        }

        /// The generation this ring was published as.
        pub fn generation(&self) -> u64 {
            self.generation
        }

        /// Leases currently held on this ring (the retire log prints it).
        pub fn users(&self) -> usize {
            self.lifetime.users()
        }

        /// Consumers this generation serves.
        pub fn consumers(&self) -> usize {
            self.consumers
        }

        /// Whether any external consumer currently holds this generation. A target composes only
        /// while this is true, and the engine's own publication hold does not count.
        pub fn is_held(&self) -> bool {
            self.lifetime.consumers() > 0
        }

        /// Texture view for ring `slot`.
        pub fn slot_view(&self, slot: usize) -> &wgpu::TextureView {
            &self.slots[slot].canvas.view
        }

        /// Texture for ring `slot`.
        pub fn slot_texture(&self, slot: usize) -> &wgpu::Texture {
            &self.slots[slot].canvas.texture
        }

        /// Selects the slot for the next frame and stages the fence operations around the next
        /// submit. Returns the slot index. The caller submits, then calls [`Self::publish`].
        pub fn prepare(&mut self, queue: &wgpu::Queue) -> Result<usize> {
            let mut signals = [0u64; RING_SIZE];
            let mut held = [false; RING_SIZE];
            for (i, slot) in self.slots.iter().enumerate() {
                signals[i] = slot.signal;
                held[i] = slot.held();
            }
            let choice = choose_slot(&signals, &held, self.next);
            self.next = (choice.index + 1) % self.slots.len();

            {
                let slot = &mut self.slots[choice.index];
                // Remember the previous pair: a consumer may claim this frame after `prepare`
                // snapshots `held()` but before the draw submits, and `guard_before_submit`
                // re-checks at that last moment.
                self.pending_guard = Some((choice.index, slot.signal, slot.free));
                if choice.wait {
                    // Every slot is handed to a live consumer. Wait for the one we picked to reach
                    // its free value on every consumer that still holds it; the wait stays on the
                    // GPU.
                    let free = slot.free;
                    if free > 0 {
                        for k in 0..slot.fences.len() {
                            if slot.holds(k) {
                                slot.fences[k].stage_wait(queue, free)?;
                            }
                        }
                    }
                }
                // Keep signal/free monotonic across a reuse: free for the previous frame is
                // signal + 1, so base the new pair on the larger of the two.
                let base = slot.signal.max(slot.free);
                let signal = base.saturating_add(1);
                for fence in &slot.fences {
                    fence.stage_signal(queue, signal)?;
                }
                slot.signal = signal;
                slot.free = signal.saturating_add(1);
            }
            #[cfg(test)]
            if choice.wait {
                self.waits += 1;
            }
            Ok(choice.index)
        }

        /// Re-validates the slot `prepare` chose, immediately before the draw submits.
        ///
        /// `prepare` decides whether to stage a wait from a snapshot of `held()`; a consumer can
        /// claim the previous frame after that snapshot (its `slot_acquired` fetch happens under
        /// the engine's publication lock, which `prepare` does not take). Without this re-check
        /// the draw could overwrite a texture the consumer is about to sample, and the consumer's
        /// wait on the previous signal would pass once the new signal lands. Staging the wait here
        /// still puts it ahead of the draw in queue order, so the GPU waits for the consumer's
        /// `free` before writing. Callers that never call this keep the old behaviour.
        pub fn guard_before_submit(&mut self, queue: &wgpu::Queue, index: usize) -> Result<()> {
            let Some((pending, prev_signal, prev_free)) = self.pending_guard.take() else {
                return Ok(());
            };
            if pending != index || prev_signal == 0 || prev_free == 0 {
                return Ok(());
            }
            let slot = &self.slots[index];
            for k in 0..slot.fences.len() {
                if slot.acquired[k].load(Ordering::Acquire) >= prev_signal
                    && slot.fences[k].completed() < prev_free
                {
                    slot.fences[k].stage_wait(queue, prev_free)?;
                }
            }
            Ok(())
        }

        /// Builds the metadata for a submitted slot. Must be called after `queue.submit`.
        pub fn publish(&mut self, index: usize) -> SharedPreview {
            self.serial = self.serial.saturating_add(1);
            let slot = &self.slots[index];
            let fence_handles: Vec<usize> = slot.fences.iter().map(|f| f.handle).collect();
            SharedPreview {
                generation: self.generation,
                slot: index as u32,
                ring_size: self.slots.len() as u32,
                width: self.width,
                height: self.height,
                format: self.format,
                handle: slot.canvas.handle,
                consumer_index: 0,
                consumers: self.consumers as u32,
                fence_handle: fence_handles[0],
                fence_handles,
                luid: self.luid,
                signal_value: slot.signal,
                free_value: slot.free,
                serial: self.serial,
                lifetime: self.lifetime.clone(),
                slot_acquired: slot.acquired[0].clone(),
                slot_acquired_all: slot.acquired.clone(),
            }
        }
    }
}

#[cfg(windows)]
pub use dx12::{SharedCanvasRing, RING_SIZE};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_cycles_through_every_slot_when_all_are_free() {
        let signals = [0, 0, 0];
        let held = [false, false, false];
        for (next, expect) in [(0, 0), (1, 1), (2, 2)] {
            assert_eq!(
                choose_slot(&signals, &held, next),
                SlotChoice {
                    index: expect,
                    wait: false
                }
            );
        }
    }

    #[test]
    fn an_acquired_slot_is_waited_on_before_reuse() {
        // Slot 0 was handed to a consumer and is still held; the other two were never used.
        let choice = choose_slot(&[4, 0, 0], &[true, false, false], 0);
        assert_eq!(
            choice,
            SlotChoice {
                index: 1,
                wait: false
            }
        );
        // Every slot is held by some consumer: reuse one and stage a wait.
        let choice = choose_slot(&[4, 5, 6], &[true, true, true], 0);
        assert_eq!(
            choice,
            SlotChoice {
                index: 0,
                wait: true
            }
        );
    }

    #[test]
    fn a_fence_that_reached_signal_but_not_free_still_needs_a_wait() {
        // After the consumer's Wait(signal) the fence is at signal, but the texture is still in
        // use. The slot is held until free_value = signal + 1.
        let choice = choose_slot(&[7], &[true], 0);
        assert_eq!(
            choice,
            SlotChoice {
                index: 0,
                wait: true
            }
        );
    }

    #[test]
    fn a_slot_never_acquired_is_overwritten_without_a_wait() {
        let choice = choose_slot(&[9, 0, 0], &[false, false, false], 0);
        assert_eq!(
            choice,
            SlotChoice {
                index: 0,
                wait: false
            }
        );
    }

    #[test]
    fn a_slot_whose_fence_reached_free_is_reusable() {
        let choice = choose_slot(&[7], &[false], 0);
        assert_eq!(
            choice,
            SlotChoice {
                index: 0,
                wait: false
            }
        );
    }

    #[test]
    fn a_generation_lifetime_tracks_acquires_and_releases() {
        let lifetime = SharedPreviewLifetime::default();
        assert!(!lifetime.in_use());
        lifetime.acquire();
        lifetime.acquire();
        assert_eq!(lifetime.users(), 2);
        assert!(lifetime.in_use());
        lifetime.release();
        assert_eq!(lifetime.users(), 1);
        lifetime.release();
        assert!(!lifetime.in_use());
        // Releasing more than acquired is a no-op, never a wrap-around.
        lifetime.release();
        assert_eq!(lifetime.users(), 0);
    }

    #[test]
    fn consumer_leases_are_counted_separately_from_the_publication_hold() {
        let lifetime = SharedPreviewLifetime::default();
        // The engine publishes: the ring is pinned but nobody displays it.
        lifetime.acquire();
        assert!(lifetime.in_use());
        assert_eq!(lifetime.consumers(), 0);
        // Two windows acquire the same generation.
        lifetime.consumer_acquire();
        lifetime.consumer_acquire();
        assert_eq!(lifetime.consumers(), 2);
        assert_eq!(lifetime.users(), 3);
        lifetime.consumer_release();
        assert_eq!(lifetime.consumers(), 1);
        lifetime.consumer_release();
        assert_eq!(lifetime.consumers(), 0);
        assert!(lifetime.in_use(), "the publication hold is still there");
        lifetime.release();
        assert!(!lifetime.in_use());
    }

    #[test]
    fn a_preview_hands_each_consumer_its_own_fence() {
        let lifetime = SharedPreviewLifetime::default();
        let acquired: Vec<Arc<AtomicU64>> = (0..2).map(|_| Arc::new(AtomicU64::new(0))).collect();
        let preview = SharedPreview {
            generation: 7,
            slot: 1,
            ring_size: 3,
            width: 16,
            height: 16,
            format: SharedPreviewFormat::Bgra8,
            handle: 0x100,
            consumer_index: 0,
            consumers: 2,
            fence_handle: 0x200,
            fence_handles: vec![0x200, 0x201],
            luid: 0,
            signal_value: 5,
            free_value: 6,
            serial: 3,
            lifetime: lifetime.clone(),
            slot_acquired: acquired[0].clone(),
            slot_acquired_all: acquired.clone(),
        };
        let first = preview.for_consumer(0).expect("consumer 0");
        let second = preview.for_consumer(1).expect("consumer 1");
        assert_eq!(first.fence_handle, 0x200);
        assert_eq!(second.fence_handle, 0x201);
        assert_eq!(second.consumer_index, 1);
        assert!(Arc::ptr_eq(&second.slot_acquired, &acquired[1]));
        assert!(preview.for_consumer(2).is_none());
    }
}

// ---------------------------------------------------------------------------
// Spike: can a *second* wgpu D3D12 device in this process open a published
// slot's NT handle, wrap it with `create_texture_from_hal`, wait on the slot's
// shared fence and sample it? This is the shape the egui shell would need to
// show the preview without a read-back (see docs/archive/wip/perf/AUDIT-PREVIEW.md S1).
// It is the go/no-go for that switch, and the only part wgpu cannot tell us
// from its types.
// ---------------------------------------------------------------------------
#[cfg(all(test, windows))]
mod d3d12_import {
    use super::dx12::SharedCanvasRing;
    use super::SharedPreviewFormat;
    use windows::Win32::Foundation::{HANDLE, LUID};
    use windows::Win32::Graphics::Direct3D12::{ID3D12Fence, ID3D12Resource};

    const RED: wgpu::Color = wgpu::Color {
        r: 1.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    /// Deliberately not the preview shader: one tap, no derivatives, so a failure is about the
    /// import and not about the filter.
    const SAMPLE_SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
struct V {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};
@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    let x = f32(i & 1u);
    let y = f32((i >> 1u) & 1u);
    var o: V;
    o.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    o.uv = vec2<f32>(x, y);
    return o;
}
@fragment
fn fs(v: V) -> @location(0) vec4<f32> {
    return textureSample(src, samp, v.uv);
}
"#;

    fn luid_value(luid: LUID) -> i64 {
        (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart)
    }

    fn device(adapter: &wgpu::Adapter, label: &str) -> Option<(wgpu::Device, wgpu::Queue)> {
        match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some(label),
            ..Default::default()
        })) {
            Ok(pair) => Some(pair),
            Err(error) => {
                eprintln!("skip D3D12 import test: no device ({error})");
                None
            }
        }
    }

    fn adapter() -> Option<wgpu::Adapter> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            flags: wgpu::InstanceFlags::debugging(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        })) {
            Ok(adapter) => Some(adapter),
            Err(error) => {
                eprintln!("skip D3D12 import test: no DX12 adapter ({error})");
                None
            }
        }
    }

    #[test]
    fn a_second_device_samples_a_published_slot_through_its_nt_handles() {
        let _creating = crate::gpu::device_creation_lock();
        let Some(adapter) = adapter() else { return };
        let Some((producer_device, producer_queue)) = device(&adapter, "ring producer") else {
            return;
        };
        let Some((consumer_device, consumer_queue)) = device(&adapter, "ring consumer") else {
            return;
        };
        drop(_creating);

        // Producer: one shared ring, one slot cleared to red and published with its fence value.
        let mut ring = match SharedCanvasRing::new(
            &producer_device,
            (16, 16),
            SharedPreviewFormat::Bgra8,
            99,
            1,
        ) {
            Ok(ring) => ring,
            Err(error) => {
                eprintln!("skip D3D12 import test: no shared ring ({error:#})");
                return;
            }
        };
        let slot = ring.prepare(&producer_queue).expect("prepare slot");
        {
            let mut encoder = producer_device.create_command_encoder(&Default::default());
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear slot"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: ring.slot_view(slot),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(RED),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            producer_queue.submit([encoder.finish()]);
        }
        let meta = ring.publish(slot);

        // Consumer: open both NT handles on its own device. Same adapter is required, so the test
        // asserts the LUID the app would have to check.
        let (resource, fence) = {
            let hal = unsafe { consumer_device.as_hal::<wgpu::hal::api::Dx12>() }
                .expect("consumer is a D3D12 device");
            let raw = hal.raw_device();
            let luid = luid_value(unsafe { raw.GetAdapterLuid() });
            assert_eq!(
                luid, meta.luid,
                "producer and consumer are the same adapter"
            );
            let mut resource: Option<ID3D12Resource> = None;
            unsafe { raw.OpenSharedHandle(HANDLE(meta.handle as *mut _), &mut resource) }
                .expect("OpenSharedHandle(texture)");
            let mut fence: Option<ID3D12Fence> = None;
            unsafe { raw.OpenSharedHandle(HANDLE(meta.fence_handle as *mut _), &mut fence) }
                .expect("OpenSharedHandle(fence)");
            (resource.expect("texture resource"), fence.expect("fence"))
        };

        // Wrap it as a sampled-only wgpu texture: an opened shared resource is read-only, so no
        // render attachment and no copy destination is allowed here.
        let size = wgpu::Extent3d {
            width: meta.width,
            height: meta.height,
            depth_or_array_layers: 1,
        };
        let desc = wgpu::TextureDescriptor {
            label: Some("imported preview"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        };
        let hal_texture = unsafe {
            wgpu::hal::dx12::Device::texture_from_raw(
                resource.clone(),
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureDimension::D2,
                size,
                1,
                1,
                None,
            )
        };
        let scope = consumer_device.push_error_scope(wgpu::ErrorFilter::Validation);
        let imported = unsafe {
            consumer_device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                hal_texture,
                &desc,
                wgpu::TextureUses::UNINITIALIZED,
                // The producer cleared the slot to red before publishing, so its contents are
                // valid; without this, wgpu's lazy clear fails against `clear_mode: None`.
                true,
            )
        };
        assert!(
            pollster::block_on(scope.pop()).is_none(),
            "wgpu rejected the imported texture"
        );
        let view = imported.create_view(&Default::default());

        // Sample it into 8x8 RGBA8 and copy that back.
        let target = consumer_device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sample target"),
            size: wgpu::Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let target_view = target.create_view(&Default::default());
        let module = consumer_device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("sample"),
            source: wgpu::ShaderSource::Wgsl(SAMPLE_SHADER.into()),
        });
        let layout = consumer_device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sample"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout =
            consumer_device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("sample"),
                bind_group_layouts: &[Some(&layout)],
                ..Default::default()
            });
        let pipeline = consumer_device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("sample"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = consumer_device.create_sampler(&wgpu::SamplerDescriptor::default());
        let bind_group = consumer_device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sample"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let readback = consumer_device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sample readback"),
            size: 256 * 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        // The consumer's wait is staged on its queue before the submit that samples the slot, and
        // its free signal after that submit, exactly as the Qt path does.
        {
            let hal = unsafe { consumer_queue.as_hal::<wgpu::hal::api::Dx12>() }
                .expect("consumer queue is D3D12");
            hal.add_wait_fence(fence.clone(), meta.signal_value);
        }
        let mut encoder = consumer_device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sample slot"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
        );
        // The protocol stages both fence operations before the submit: wgpu-hal enqueues the wait
        // before the command lists and the signal after them, so `free_value` is reached only once
        // the sampling commands have completed on the GPU.
        {
            let hal = unsafe { consumer_queue.as_hal::<wgpu::hal::api::Dx12>() }
                .expect("consumer queue is D3D12");
            hal.add_signal_fence(fence.clone(), meta.free_value);
        }
        consumer_queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = consumer_device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(10)),
        });
        {
            let data = readback.slice(..).get_mapped_range().expect("mapped range");
            let pixel = &data[0..4];
            assert_eq!(
                pixel,
                &[255, 0, 0, 255],
                "the imported slot samples as the red the producer cleared"
            );
        }
        readback.unmap();

        // The consumer's free signal is the lease release the producer waits on before reusing the
        // slot: the fence must have reached the value without the CPU waiting on the GPU.
        let completed = unsafe { fence.GetCompletedValue() };
        assert!(
            completed >= meta.free_value,
            "consumer signalled free_value {completed} >= {}",
            meta.free_value
        );

        // Second frame on the same slot: the producer can reuse it because the consumer freed it.
        let slot = ring.prepare(&producer_queue).expect("prepare second slot");
        assert_ne!(slot, meta.slot as usize, "round-robin moved on");
    }
}
