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
//! * one shared fence per ring slot with two values per published frame: the producer signals
//!   `signal_value` after the submit that wrote the slot, and the consumer signals
//!   `free_value = signal_value + 1` after its sampling commands are submitted. The producer
//!   waits for `free_value` before overwriting a slot that was handed to a consumer.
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

    pub fn wgpu(self) -> wgpu::TextureFormat {
        match self {
            SharedPreviewFormat::Bgra8 => wgpu::TextureFormat::Bgra8Unorm,
            SharedPreviewFormat::Rgba16F => wgpu::TextureFormat::Rgba16Float,
        }
    }

    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            SharedPreviewFormat::Bgra8 => 4,
            SharedPreviewFormat::Rgba16F => 8,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SharedPreviewFormat::Bgra8 => "BGRA8",
            SharedPreviewFormat::Rgba16F => "RGBA16F",
        }
    }
}

/// Reference count for one published generation. The engine's acquire/release calls move this
/// count; the compositor keeps a retired ring alive while a consumer may still sample it after a
/// resize or format switch.
#[derive(Clone, Debug, Default)]
pub struct SharedPreviewLifetime {
    users: Arc<AtomicUsize>,
}

impl SharedPreviewLifetime {
    pub fn acquire(&self) {
        self.users.fetch_add(1, Ordering::AcqRel);
    }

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

    pub fn in_use(&self) -> bool {
        self.users.load(Ordering::Acquire) > 0
    }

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
    /// NT fence handle for the slot's shared fence.
    pub fence_handle: usize,
    /// Adapter LUID of the producing device. The consumer must open the handles on this adapter.
    pub luid: i64,
    /// Monotonic value the producer signalled after submitting this frame. Per slot the values
    /// are `1, 3, 5, ...`.
    pub signal_value: u64,
    /// Value the consumer must signal after it has submitted its sampling commands. Always
    /// `signal_value + 1`; the producer waits for it before reusing the slot. Per slot the values
    /// are `2, 4, 6, ...`.
    pub free_value: u64,
    /// Producer frame counter, for diagnostics.
    pub serial: u64,
    /// Keeps the generation (and any retired ring) alive until the consumer releases it.
    pub lifetime: SharedPreviewLifetime,
    /// Highest signal value handed out by an acquire; the producer only waits for the consumer
    /// when it actually happened (a slot that was never acquired can be overwritten).
    pub slot_acquired: Arc<AtomicU64>,
}

/// Pick the next ring slot and whether the producer must stage a fence wait before writing it.
///
/// A slot is free when it has never been submitted (`signal == 0`), when no consumer ever acquired
/// that signal, or when the shared fence has reached that frame's `free` value (the consumer
/// finished sampling and signalled it). If no slot is free the producer picks the round-robin slot
/// and stages a GPU wait on its `free` value, which applies back-pressure without blocking the CPU.
///
/// `completed` is the fence's current completed value. It must be compared with `free`, never
/// with `signal`: after the consumer's `Wait(signal)` the fence is at `signal`, so using `signal`
/// would let the producer overwrite a texture the consumer is still sampling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlotChoice {
    index: usize,
    wait: bool,
}

fn choose_slot(
    signals: &[u64],
    frees: &[u64],
    acquired: &[u64],
    completed: &[u64],
    next: usize,
) -> SlotChoice {
    let len = signals.len();
    debug_assert!(len > 0 && frees.len() == len && acquired.len() == len && completed.len() == len);
    for offset in 0..len {
        let index = (next + offset) % len;
        let signal = signals[index];
        if signal == 0 {
            return SlotChoice { index, wait: false };
        }
        // The consumer has not been handed this value yet: overwriting is safe.
        if acquired[index] < signal {
            return SlotChoice { index, wait: false };
        }
        // The consumer finished with the slot (the fence reached free_value).
        let free = frees[index];
        debug_assert!(
            free > signal,
            "slot {index}: free_value must exceed signal_value"
        );
        if free > signal && completed[index] >= free {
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

    use super::{choose_slot, SharedPreview, SharedPreviewFormat, SharedPreviewLifetime};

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

    /// One app-owned, NT-shareable D3D12 texture wrapped as a wgpu render target.
    pub struct SharedCanvas {
        pub texture: wgpu::Texture,
        pub view: wgpu::TextureView,
        /// NT handle. Owned by this struct and closed on drop.
        pub handle: usize,
        pub luid: i64,
        /// Producer fence. Consumers wait on `signal_value` and signal `free_value` on the same
        /// fence (opened from `fence_handle`).
        pub fence: ID3D12Fence,
        pub fence_handle: usize,
        /// The raw resource. wgpu's wrapper does not own it; keeping it alive is required.
        pub _resource: ID3D12Resource,
    }

    impl SharedCanvas {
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
            let (resource, handle, fence, fence_handle, luid) = {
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

                let fence: ID3D12Fence = unsafe { raw.CreateFence(0, D3D12_FENCE_FLAG_SHARED) }
                    .context("CreateFence")?;
                let fence_child: ID3D12DeviceChild = fence.cast()?;
                let fence_handle = unsafe {
                    raw.CreateSharedHandle(&fence_child, None, GENERIC_ALL.0, PCWSTR::null())
                }
                .context("CreateSharedHandle(preview fence)")?;

                (resource, handle, fence, fence_handle, luid)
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
                )
            };

            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            let texture = unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                    hal_texture,
                    &desc,
                    wgpu::TextureUses::UNINITIALIZED,
                )
            };
            if let Some(err) = pollster::block_on(scope.pop()) {
                unsafe {
                    let _ = CloseHandle(handle);
                    let _ = CloseHandle(fence_handle);
                }
                bail!("wgpu rejected create_texture_from_hal: {err}");
            }

            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            Ok(Self {
                texture,
                view,
                handle: handle.0 as usize,
                luid,
                fence,
                fence_handle: fence_handle.0 as usize,
                _resource: resource,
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

    impl Drop for SharedCanvas {
        fn drop(&mut self) {
            // The D3D12 command lists keep their own references while the GPU is still using the
            // resource, so closing the NT handles and dropping our references is safe.
            unsafe {
                let _ = CloseHandle(HANDLE(self.handle as *mut _));
                let _ = CloseHandle(HANDLE(self.fence_handle as *mut _));
            }
        }
    }

    struct SharedSlot {
        canvas: SharedCanvas,
        /// Last value the producer signalled on this slot's fence (the current frame's
        /// `signal_value`; odd).
        signal: u64,
        /// Value the consumer must signal after sampling the frame identified by `signal`
        /// (`signal + 1`; even). The next producer reuse waits for this value.
        free: u64,
        /// Highest signal value handed to a consumer by `acquire`.
        acquired: Arc<AtomicU64>,
    }

    /// Three shared canvases and one shared fence per slot, with monotonic per-slot values.
    ///
    /// For each slot the producer publishes `signal = 1, 3, 5, ...` and asks the consumer for
    /// `free = 2, 4, 6, ...`. A slot may be overwritten when it was never acquired, or when the
    /// fence has reached that frame's `free` value. Otherwise `prepare` stages a wait on `free`
    /// after the new frame's signal, so the render thread never blocks on the consumer.
    pub struct SharedCanvasRing {
        slots: Vec<SharedSlot>,
        next: usize,
        generation: u64,
        serial: u64,
        width: u32,
        height: u32,
        format: SharedPreviewFormat,
        luid: i64,
        lifetime: SharedPreviewLifetime,
        /// Number of GPU waits staged because every slot was still held by a consumer. Test-only;
        /// used by the shared-preview integration test to prove reuse waits for `free_value`.
        #[cfg(test)]
        waits: u64,
    }

    impl SharedCanvasRing {
        pub fn new(
            device: &wgpu::Device,
            size: (u32, u32),
            format: SharedPreviewFormat,
            generation: u64,
        ) -> Result<Self> {
            let mut slots = Vec::with_capacity(RING_SIZE);
            for _ in 0..RING_SIZE {
                slots.push(SharedSlot {
                    canvas: SharedCanvas::new(device, size, format)?,
                    signal: 0,
                    free: 0,
                    acquired: Arc::new(AtomicU64::new(0)),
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
                lifetime: SharedPreviewLifetime::default(),
                #[cfg(test)]
                waits: 0,
            })
        }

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

        pub fn slot_view(&self, slot: usize) -> &wgpu::TextureView {
            &self.slots[slot].canvas.view
        }

        pub fn slot_texture(&self, slot: usize) -> &wgpu::Texture {
            &self.slots[slot].canvas.texture
        }

        /// Selects the slot for the next frame and stages the fence operations around the next
        /// submit. Returns the slot index. The caller submits, then calls [`Self::publish`].
        pub fn prepare(&mut self, queue: &wgpu::Queue) -> Result<usize> {
            let mut signals = [0u64; RING_SIZE];
            let mut frees = [0u64; RING_SIZE];
            let mut acquired = [0u64; RING_SIZE];
            let mut completed = [0u64; RING_SIZE];
            for (i, slot) in self.slots.iter().enumerate() {
                signals[i] = slot.signal;
                frees[i] = slot.free;
                acquired[i] = slot.acquired.load(Ordering::Acquire);
                completed[i] = slot.canvas.completed();
            }
            let choice = choose_slot(&signals, &frees, &acquired, &completed, self.next);
            self.next = (choice.index + 1) % self.slots.len();

            {
                let slot = &mut self.slots[choice.index];
                if choice.wait {
                    // Every slot is handed to a live consumer. Wait for the one we picked to reach
                    // its free value before the new frame overwrites it; the wait stays on the GPU.
                    let free = slot.free;
                    if free > 0 {
                        slot.canvas.stage_wait(queue, free)?;
                    }
                }
                // Keep signal/free monotonic across a reuse: free for the previous frame is
                // signal + 1, so base the new pair on the larger of the two.
                let base = slot.signal.max(slot.free);
                let signal = base.saturating_add(1);
                slot.canvas.stage_signal(queue, signal)?;
                slot.signal = signal;
                slot.free = signal.saturating_add(1);
            }
            #[cfg(test)]
            if choice.wait {
                self.waits += 1;
            }
            Ok(choice.index)
        }

        /// Builds the metadata for a submitted slot. Must be called after `queue.submit`.
        pub fn publish(&mut self, index: usize) -> SharedPreview {
            self.serial = self.serial.saturating_add(1);
            let slot = &self.slots[index];
            SharedPreview {
                generation: self.generation,
                slot: index as u32,
                ring_size: self.slots.len() as u32,
                width: self.width,
                height: self.height,
                format: self.format,
                handle: slot.canvas.handle,
                fence_handle: slot.canvas.fence_handle,
                luid: self.luid,
                signal_value: slot.signal,
                free_value: slot.free,
                serial: self.serial,
                lifetime: self.lifetime.clone(),
                slot_acquired: slot.acquired.clone(),
            }
        }
    }
}

#[cfg(windows)]
pub use dx12::SharedCanvasRing;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_cycles_through_every_slot_when_all_are_free() {
        let signals = [0, 0, 0];
        let frees = [0, 0, 0];
        let acquired = [0, 0, 0];
        let completed = [0, 0, 0];
        let first = choose_slot(&signals, &frees, &acquired, &completed, 0);
        assert_eq!(
            first,
            SlotChoice {
                index: 0,
                wait: false
            }
        );
        let second = choose_slot(&signals, &frees, &acquired, &completed, 1);
        assert_eq!(
            second,
            SlotChoice {
                index: 1,
                wait: false
            }
        );
        let third = choose_slot(&signals, &frees, &acquired, &completed, 2);
        assert_eq!(
            third,
            SlotChoice {
                index: 2,
                wait: false
            }
        );
    }

    #[test]
    fn an_acquired_slot_is_waited_on_before_reuse() {
        let signals = [4, 0, 0];
        let frees = [5, 0, 0];
        let acquired = [4, 0, 0];
        let completed = [3, 0, 0];
        let choice = choose_slot(&signals, &frees, &acquired, &completed, 0);
        assert_eq!(
            choice,
            SlotChoice {
                index: 1,
                wait: false
            }
        );
        // Only acquired, unfinished slots remain if the others are busy: stage a wait on free.
        let choice = choose_slot(&[4, 5, 6], &[5, 6, 7], &[4, 5, 6], &[3, 4, 5], 0);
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
        // use. Reuse must wait for free_value = signal + 1.
        let choice = choose_slot(&[7], &[8], &[7], &[7], 0);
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
        let signals = [9, 0, 0];
        let frees = [10, 0, 0];
        let acquired = [0, 0, 0];
        let completed = [0, 0, 0];
        let choice = choose_slot(&signals, &frees, &acquired, &completed, 0);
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
        let choice = choose_slot(&[7], &[8], &[7], &[8], 0);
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
}
