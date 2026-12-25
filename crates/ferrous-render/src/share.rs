//! Pictures one device has already made, so neither the next frame nor the other canvas makes them
//! again.
//!
//! The landscape and vertical canvases are two compositors on one device and one queue, run one
//! after the other by one thread. Both draw the same sources, and both used to do all the work for
//! them: upload the pixels, then run the filters. A filter also ran again on every composition even
//! when its source had not moved, which for a 30 fps webcam over a 60 fps game is every other time.
//!
//! [`PictureStore`] holds two lists the compositors of a device share:
//!
//! - **uploads**: which picture each source texture holds right now. A compositor that needs a
//!   picture another one has uploaded draws from that texture.
//! - **filtered**: the result of a whole filter chain on one picture. The same picture with the same
//!   chain is drawn from here, whoever ran it.
//!
//! Why drawing another compositor's texture is safe: everything goes through one queue in
//! submission order. A texture found here was written by an earlier submission (or by a
//! `write_texture` queued before the finder's own submission), and its owner can only overwrite it
//! in a later composition, whose writes are queued after the finder's submission.
//!
//! Pictures are known by the address of their buffer. The lists keep a `Weak` to it: that is enough
//! to stop the address being given to another picture, and it does not keep the pixels alive, so a
//! source's buffer pool still gets them back.

use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use crate::filters::GpuFilter;

type Picture = Weak<Vec<u8>>;

fn same(a: &Picture, b: &Arc<Vec<u8>>) -> bool {
    std::ptr::eq(a.as_ptr(), Arc::as_ptr(b))
}

struct Upload {
    picture: Picture,
    /// The compositor whose texture this is.
    owner: u64,
    /// The part of the picture the texture holds: x, y, width, height.
    part: [u32; 4],
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct Filtered {
    picture: Picture,
    size: (u32, u32),
    filters: Vec<GpuFilter>,
    view: wgpu::TextureView,
    /// The store's clock when it was last drawn.
    used: u64,
}

#[derive(Default)]
struct Lists {
    uploads: Vec<Upload>,
    filtered: Vec<Filtered>,
    clock: u64,
    next_owner: u64,
}

/// See the module's own text. One per compositor on the device, all on the same lists.
pub(crate) struct PictureStore {
    lists: Arc<Mutex<Lists>>,
    owner: u64,
}

impl PictureStore {
    pub(crate) fn new() -> Self {
        Self {
            lists: Arc::default(),
            owner: 0,
        }
    }

    /// The handle for another compositor on the same device.
    pub(crate) fn for_another(&self) -> Self {
        let owner = {
            let mut lists = self.lists.lock();
            lists.next_owner += 1;
            lists.next_owner
        };
        Self {
            lists: self.lists.clone(),
            owner,
        }
    }

    /// `texture` now holds `part` of `picture`. Whatever it held before is forgotten.
    pub(crate) fn wrote(
        &self,
        picture: &Arc<Vec<u8>>,
        part: [u32; 4],
        texture: &wgpu::Texture,
        view: &wgpu::TextureView,
    ) {
        let mut lists = self.lists.lock();
        lists.uploads.retain(|u| &u.texture != texture);
        lists.uploads.push(Upload {
            picture: Arc::downgrade(picture),
            owner: self.owner,
            part,
            texture: texture.clone(),
            view: view.clone(),
        });
    }

    /// `texture` is about to be reused or dropped: nobody may draw from it any more.
    pub(crate) fn forget(&self, texture: &wgpu::Texture) {
        let mut lists = self.lists.lock();
        lists.uploads.retain(|u| &u.texture != texture);
    }

    /// A texture another compositor uploaded that holds at least `part` of `picture`, and the part
    /// it does hold.
    ///
    /// Never one of the asker's own: those it finds in its own cache, where it also knows whether
    /// it is about to overwrite them.
    pub(crate) fn uploaded(
        &self,
        picture: &Arc<Vec<u8>>,
        part: [u32; 4],
    ) -> Option<(wgpu::TextureView, [u32; 4])> {
        let [x, y, w, h] = part;
        let lists = self.lists.lock();
        lists
            .uploads
            .iter()
            .find(|u| {
                let [ux, uy, uw, uh] = u.part;
                u.owner != self.owner
                    && same(&u.picture, picture)
                    && ux <= x
                    && uy <= y
                    && ux + uw >= x + w
                    && uy + uh >= y + h
            })
            .map(|u| (u.view.clone(), u.part))
    }

    /// Starts one compositor's frame.
    pub(crate) fn begin_frame(&self) {
        self.lists.lock().clock += 1;
    }

    /// The result of `filters` on `picture`, if it has been made.
    pub(crate) fn filtered(
        &self,
        picture: &Arc<Vec<u8>>,
        size: (u32, u32),
        filters: &[GpuFilter],
    ) -> Option<wgpu::TextureView> {
        let mut lists = self.lists.lock();
        let clock = lists.clock;
        let hit = lists.filtered.iter_mut().find(|f| {
            f.size == size && same(&f.picture, picture) && f.filters.as_slice() == filters
        })?;
        hit.used = clock;
        Some(hit.view.clone())
    }

    /// Compositors that may still want a picture from a frame ago: one frame of each.
    fn frame_span(&self) -> u64 {
        Arc::strong_count(&self.lists) as u64
    }

    /// A texture for the result of `filters` on `picture`, already listed under it; the caller draws
    /// into it before its next submission is done. The texture of a result no compositor drew in its
    /// last frame is used again, so a moving source goes round a few textures instead of making one
    /// per picture.
    pub(crate) fn make_filtered(
        &self,
        picture: &Arc<Vec<u8>>,
        size: (u32, u32),
        filters: &[GpuFilter],
        create: impl FnOnce() -> wgpu::TextureView,
    ) -> wgpu::TextureView {
        let span = self.frame_span();
        let mut lists = self.lists.lock();
        let clock = lists.clock;
        let old = lists
            .filtered
            .iter()
            .position(|f| f.size == size && clock.saturating_sub(f.used) >= span);
        let view = match old {
            Some(i) => lists.filtered.swap_remove(i).view,
            None => create(),
        };
        lists.filtered.push(Filtered {
            picture: Arc::downgrade(picture),
            size,
            filters: filters.to_vec(),
            view: view.clone(),
            used: clock,
        });
        view
    }

    /// Ends one compositor's frame: drops results nobody has drawn for a few frames. The margin over
    /// [`Self::make_filtered`]'s rule is what lets a moving source find its old texture again.
    ///
    /// `live` says whether the caller still has a texture. An upload is listed with the texture
    /// itself, so one whose owner let go of it without a word (a source that changed size, a cache
    /// that was cleared) would otherwise be kept for as long as its picture is: for good, for a
    /// still image.
    pub(crate) fn end_frame(&self, live: impl Fn(&wgpu::TextureView) -> bool) {
        let keep = self.frame_span() * 4;
        let mut lists = self.lists.lock();
        let clock = lists.clock;
        lists
            .filtered
            .retain(|f| clock.saturating_sub(f.used) <= keep);
        lists
            .uploads
            .retain(|u| u.picture.strong_count() > 0 && (u.owner != self.owner || live(&u.view)));
    }

    /// Whether `view` is one of the store's, so a bind group for it is worth keeping.
    pub(crate) fn holds(&self, view: &wgpu::TextureView) -> bool {
        let lists = self.lists.lock();
        lists.filtered.iter().any(|f| &f.view == view)
            || lists
                .uploads
                .iter()
                .any(|u| u.owner != self.owner && &u.view == view)
    }

    /// Bytes of the filtered pictures (the uploads belong to their compositors). Reported by the
    /// first compositor of the device only, so two canvases do not count them twice.
    pub(crate) fn vram_bytes(&self) -> u64 {
        if self.owner != 0 {
            return 0;
        }
        let lists = self.lists.lock();
        lists
            .filtered
            .iter()
            .map(|f| u64::from(f.size.0) * u64::from(f.size.1) * 4)
            .sum()
    }
}

impl Drop for PictureStore {
    fn drop(&mut self) {
        // This compositor's textures are going away with it.
        self.lists.lock().uploads.retain(|u| u.owner != self.owner);
    }
}
