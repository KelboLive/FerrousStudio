//! Basic capture sources.
//!
//! Simple source implementations: color sources, image sources, and other
//! basic capture primitives.

use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use ferrous_core::{FramePool, VideoFrame};

use crate::Source;

/// A solid-colour source.
pub struct ColorSource(VideoFrame);

impl ColorSource {
    /// Creates a solid `width` x `height` frame of `bgra`.
    pub fn new(width: u32, height: u32, bgra: [u8; 4]) -> Self {
        Self(VideoFrame::solid(width.max(1), height.max(1), bgra))
    }
}

impl Source for ColorSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        Some(self.0.clone())
    }

    fn frame_serial(&self) -> Option<u64> {
        Some(0)
    }
}

/// A still image source.
pub struct ImageSource(VideoFrame);

impl ImageSource {
    /// Loads an image file as a source.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let img = image::open(path)
            .map_err(|e| anyhow::anyhow!("can't open image {}: {e}", path.display()))?
            .to_rgba8();
        let (w, h) = img.dimensions();
        let mut data = img.into_raw();
        for px in data.as_chunks_mut::<4>().0.iter_mut() {
            px.swap(0, 2); // RGBA -> BGRA
        }
        Ok(Self(VideoFrame::new(w, h, data)))
    }
}

impl Source for ImageSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        Some(self.0.clone())
    }

    fn frame_serial(&self) -> Option<u64> {
        Some(0)
    }
}

/// SMPTE-style colour bars with a moving sweep, so dropped or frozen
/// frames are obvious in recordings.
///
/// The picture is painted into a **pooled** buffer. The old path cloned the whole template
/// (`bars`, 8.29 MB at 1080p) on every poll and then had the compositor upload it; the clone was
/// the "source copy" half of `AUDIT-CPU` #16 — the render thread copying pixels that never
/// changed. A recycled buffer is repaired only where the sweep left it and painted where the
/// sweep is now (two strips, `width/40` wide each), so the per-poll copy is a few hundred KB
/// instead of a full frame. The first poll of a buffer, and any buffer the pool cannot hand
/// back, still copies the template once: the bars are the background the sweep is drawn on.
pub struct TestPatternSource {
    width: u32,
    height: u32,
    start: Instant,
    /// The bars with no sweep: what a buffer is repaired from.
    bars: Vec<u8>,
    /// Buffers this source handed out, reused once nothing else holds them.
    pool: FramePool,
    /// The sweep's left edge last painted into each live buffer, keyed by the buffer's address.
    /// Per buffer, not per source: an encoder holding one frame makes the pool rotate, and the
    /// buffer that comes back is the one whose strip has to be repaired.
    painted: HashMap<usize, u32>,
}

/// How many distinct buffers keep their sweep position. A pool in steady state rotates one or two;
/// past this the oldest positions are forgotten and those buffers take the full template copy,
/// which is slower but always correct.
const PAINTED_BUFFERS: usize = 8;

const BARS: [[u8; 4]; 7] = [
    [192, 192, 192, 255],
    [0, 192, 192, 255],
    [192, 192, 0, 255],
    [0, 192, 0, 255],
    [192, 0, 192, 255],
    [0, 0, 192, 255],
    [192, 0, 0, 255],
];

impl TestPatternSource {
    /// Creates a colour-bar test pattern.
    pub fn new(width: u32, height: u32) -> Self {
        let (width, height) = (width.max(16), height.max(16));
        let mut bars = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let c = BARS[(x * 7 / width) as usize];
                let i = ((y * width + x) * 4) as usize;
                bars[i..i + 4].copy_from_slice(&c);
            }
        }
        Self {
            width,
            height,
            start: Instant::now(),
            bars,
            pool: FramePool::default(),
            painted: HashMap::new(),
        }
    }

    /// How wide the sweep is, in pixels.
    fn bar_w(&self) -> u32 {
        (self.width / 40).max(4)
    }

    /// The sweep's left edge at `t` seconds (it runs 0 -> width every 4 s).
    fn sweep_at(&self, t: f32) -> u32 {
        let bar_w = self.bar_w();
        ((t * 0.25).fract() * (self.width - bar_w) as f32) as u32
    }

    /// Paints one picture at `t` into `data`, which last held the picture whose sweep started at
    /// `previous` (`None`: the buffer is not this source's previous picture and needs the whole
    /// template).
    fn paint(&self, data: &mut [u8], t: f32, previous: Option<u32>) {
        let bar_w = self.bar_w();
        match previous {
            Some(old) => self.restore_strip(data, old, bar_w),
            None => data.copy_from_slice(&self.bars),
        }
        self.sweep_strip(data, self.sweep_at(t), bar_w);
    }

    /// Copies the bars back over the `bar_w`-wide column at `x0` — the sweep's own pixels, row by
    /// row, so nothing else in the buffer moves.
    fn restore_strip(&self, data: &mut [u8], x0: u32, bar_w: u32) {
        let x0 = (x0.min(self.width - bar_w)) as usize;
        let bar = bar_w as usize * 4;
        let row = self.width as usize * 4;
        for y in 0..self.height as usize {
            let i = y * row + x0 * 4;
            data[i..i + bar].copy_from_slice(&self.bars[i..i + bar]);
        }
    }

    /// Paints the sweep itself (opaque white) over the `bar_w`-wide column at `x0`.
    fn sweep_strip(&self, data: &mut [u8], x0: u32, bar_w: u32) {
        let x0 = (x0.min(self.width - bar_w)) as usize;
        let bar = bar_w as usize * 4;
        let row = self.width as usize * 4;
        for y in 0..self.height as usize {
            let i = y * row + x0 * 4;
            for px in data[i..i + bar].as_chunks_mut::<4>().0.iter_mut() {
                px.copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }

    /// The picture at `t` seconds, painted into a pooled buffer (see the type's comment). Public so
    /// a test can compose a determinate picture: `latest_frame` is this with the source's own clock.
    pub fn frame_at(&mut self, t: f32) -> VideoFrame {
        let len = (self.width * self.height * 4) as usize;
        let (mut data, fresh) = self.pool.take(len);
        // The address identifies the allocation only while it is alive; `take` says when the buffer
        // is new (zeroed), and then no remembered strip can belong to it.
        let addr = data.as_ptr() as usize;
        let previous = if fresh {
            self.painted.remove(&addr);
            None
        } else {
            self.painted.get(&addr).copied()
        };
        self.paint(&mut data, t, previous);
        if self.painted.len() >= PAINTED_BUFFERS && !self.painted.contains_key(&addr) {
            // More buffers in flight than we track: forget them all. Every one then takes the
            // template copy once, which is what the old path did every poll.
            self.painted.clear();
        }
        self.painted.insert(addr, self.sweep_at(t));
        let frame = VideoFrame::new(self.width, self.height, data);
        self.pool.track(&frame);
        frame
    }
}

impl Source for TestPatternSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        Some(self.frame_at(self.start.elapsed().as_secs_f32()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the old code produced: a fresh clone of the template with the sweep fully repainted.
    fn reference(source: &TestPatternSource, t: f32) -> Vec<u8> {
        let mut data = source.bars.clone();
        let bar_w = source.bar_w();
        let pos = source.sweep_at(t);
        for y in 0..source.height {
            for x in pos..pos + bar_w {
                let i = ((y * source.width + x) * 4) as usize;
                data[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        data
    }

    /// The pooled, incrementally repaired picture is byte-identical to the clone-and-repaint one,
    /// including across the sweep's wrap and while the pool rotates buffers.
    #[test]
    fn a_recycled_buffer_draws_the_same_picture_as_a_fresh_clone() {
        let mut source = TestPatternSource::new(320, 180);
        let mut held: Vec<VideoFrame> = Vec::new();
        for step in 0..120 {
            // Fast enough to wrap (every 4 s) and to jump many pixels between polls.
            let t = step as f32 * 0.37;
            let frame = source.frame_at(t);
            assert_eq!(
                *frame.data,
                reference(&source, t),
                "step {step} (t {t}) is not the clone-and-repaint picture"
            );
            // Every other frame is still held by "an encoder", so the pool has to rotate.
            if step % 2 == 0 {
                held.push(frame);
            }
            while held.len() > 2 {
                held.remove(0);
            }
        }
    }

    /// A plain poll through `latest_frame` reuses the previous buffer instead of allocating one.
    #[test]
    fn the_test_pattern_reuses_its_frame_buffer() {
        let mut source = TestPatternSource::new(320, 180);
        let first = source.latest_frame().expect("a picture");
        let first_ptr = first.data.as_ptr();
        drop(first); // the engine drew it; nothing else holds it
        let second = source.latest_frame().expect("a picture");
        assert_eq!(
            second.data.as_ptr(),
            first_ptr,
            "the second poll allocated a new buffer instead of recycling the first"
        );
        // And a buffer a consumer still holds is not written under it.
        let third = source.latest_frame().expect("a picture");
        assert_ne!(
            third.data.as_ptr(),
            second.data.as_ptr(),
            "the pool painted the buffer a held frame still owns"
        );
    }
}
