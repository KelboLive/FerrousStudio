use std::path::Path;
use std::time::Instant;

use ferrous_core::{FramePool, VideoFrame};

use crate::Source;

pub struct ColorSource(VideoFrame);

impl ColorSource {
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

pub struct ImageSource(VideoFrame);

impl ImageSource {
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
pub struct TestPatternSource {
    width: u32,
    height: u32,
    start: Instant,
    bars: Vec<u8>,
    /// Pixel buffers recycled from the frames the engine has finished with (see
    /// [`FramePool`]): the pattern clones a whole frame every poll, which at 1080p60 was one
    /// allocation and 8.29 MB of first-touch pages per poll (`AUDIT-CAPTURE` F6). A buffer is only
    /// handed out again once nothing holds it, so a frame the compositor's memo or `same_buffer`
    /// still references keeps its own pixels; the memo compares buffer *identity*, so a recycled
    /// buffer can never make an older picture look like the newest one.
    pool: FramePool,
}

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
        }
    }
}

impl Source for TestPatternSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        let (mut data, _fresh) = self.pool.take((self.width * self.height * 4) as usize);
        // Fully overwritten either way: a recycled buffer holds the previous picture.
        data.copy_from_slice(&self.bars);
        let t = self.start.elapsed().as_secs_f32();
        let bar_w = (self.width / 40).max(4);
        let pos = ((t * 0.25).fract() * (self.width - bar_w) as f32) as u32;
        for y in 0..self.height {
            for x in pos..pos + bar_w {
                let i = ((y * self.width + x) * 4) as usize;
                data[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let frame = VideoFrame::new(self.width, self.height, data);
        self.pool.track(&frame);
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pattern is the same picture it always was: the bars, with one `bar_w`-wide white
    /// column run somewhere in the middle.
    #[test]
    fn pattern_pixels_are_the_bars_plus_one_white_run() {
        let (w, h) = (64u32, 48u32);
        let mut s = TestPatternSource::new(w, h);
        let f = s.latest_frame().expect("a frame");
        assert_eq!((f.width, f.height), (w, h));
        assert_eq!(f.data.len(), (w * h * 4) as usize);
        let bar_w = (w / 40).max(4);
        let white: Vec<bool> = (0..w)
            .map(|x| {
                (0..h).all(|y| {
                    let i = ((y * w + x) * 4) as usize;
                    f.data[i..i + 4] == [255, 255, 255, 255]
                })
            })
            .collect();
        let runs: Vec<usize> = white
            .iter()
            .enumerate()
            .filter(|(_, w)| **w)
            .map(|(x, _)| x)
            .collect();
        assert_eq!(runs.len(), bar_w as usize, "one white run of bar_w columns");
        assert_eq!(runs.last().unwrap() - runs.first().unwrap(), runs.len() - 1);
        for y in 0..h {
            for x in 0..w {
                if white[x as usize] {
                    continue;
                }
                let i = ((y * w + x) * 4) as usize;
                assert_eq!(
                    f.data[i..i + 4],
                    BARS[(x * 7 / w) as usize],
                    "bar colour at {x},{y}"
                );
            }
        }
    }

    /// A picture the engine still holds keeps its pixels, and the buffer of a finished one comes
    /// back instead of a fresh 8 MB allocation: the property the memo (which keys on buffer
    /// identity) and `same_buffer` rely on.
    #[test]
    fn a_held_frame_is_never_overwritten_and_a_released_one_is_recycled() {
        let mut s = TestPatternSource::new(64, 48);
        let a = s.latest_frame().expect("a frame");
        let a_pixels = a.data.as_ptr() as usize;
        let b = s.latest_frame().expect("a frame");
        assert!(
            !std::sync::Arc::ptr_eq(&a.data, &b.data),
            "consecutive frames must not share a buffer: the memo compares identity"
        );
        let a_sum: u64 = a.data.iter().map(|v| *v as u64).sum();
        // `a` is still held here; drawing three more frames must leave its pixels alone.
        let mut held = vec![a];
        for _ in 0..3 {
            held.push(s.latest_frame().expect("a frame"));
        }
        let a_sum_after: u64 = held[0].data.iter().map(|v| *v as u64).sum();
        assert_eq!(a_sum, a_sum_after, "a handed-out picture must not change");
        // Drop the oldest (its buffer is free): the next frame reuses that allocation.
        held.remove(0);
        let c = s.latest_frame().expect("a frame");
        assert_eq!(
            c.data.as_ptr() as usize,
            a_pixels,
            "the released buffer is recycled instead of allocating a new one"
        );
    }
}
