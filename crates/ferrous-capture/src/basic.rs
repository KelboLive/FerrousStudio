use std::path::Path;
use std::time::Instant;

use ferrous_core::VideoFrame;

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
}

/// SMPTE-style colour bars with a moving sweep, so dropped or frozen
/// frames are obvious in recordings.
pub struct TestPatternSource {
    width: u32,
    height: u32,
    start: Instant,
    bars: Vec<u8>,
    /// The last frame generated and the key it was generated for. A source is sampled several
    /// times a frame (program, vertical, multiview, studio), and the compositor caches a source
    /// texture by frame identity, so a second call with the same picture hands out the same
    /// frame and needs no new allocation or upload.
    cached: Option<(PatternKey, VideoFrame)>,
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

/// What a test-pattern frame's pixels depend on: its size, and where the sweep is. The sweep only
/// moves in whole pixels, so two calls at the same position are exactly the same picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PatternKey {
    width: u32,
    height: u32,
    pos: u32,
}

impl TestPatternSource {
    pub fn new(width: u32, height: u32) -> Self {
        let (width, height) = (width.max(16), height.max(16));
        Self {
            width,
            height,
            start: Instant::now(),
            bars: bars(width, height),
            cached: None,
        }
    }

    /// The key of the frame the clock says to draw now.
    fn key(&self) -> PatternKey {
        let t = self.start.elapsed().as_secs_f32();
        let bar_w = (self.width / 40).max(4);
        let pos = ((t * 0.25).fract() * (self.width - bar_w) as f32) as u32;
        PatternKey {
            width: self.width,
            height: self.height,
            pos,
        }
    }

    /// The frame `key` describes: the bars with the sweep drawn over them.
    fn generate(&self, key: PatternKey) -> VideoFrame {
        let mut data = if (key.width, key.height) == (self.width, self.height) {
            self.bars.clone()
        } else {
            bars(key.width, key.height)
        };
        let bar_w = (key.width / 40).max(4);
        for y in 0..key.height {
            for x in key.pos..(key.pos + bar_w).min(key.width) {
                let i = ((y * key.width + x) * 4) as usize;
                data[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        VideoFrame::new(key.width, key.height, data)
    }

    /// The cached frame for `key`, regenerated when the key (size or sweep position) changed.
    fn frame_for(&mut self, key: PatternKey) -> VideoFrame {
        if let Some((cached, frame)) = &self.cached {
            if *cached == key {
                return frame.clone();
            }
        }
        let frame = self.generate(key);
        self.cached = Some((key, frame.clone()));
        frame
    }
}

fn bars(width: u32, height: u32) -> Vec<u8> {
    let mut data = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let c = BARS[(x * 7 / width) as usize];
            let i = ((y * width + x) * 4) as usize;
            data[i..i + 4].copy_from_slice(&c);
        }
    }
    data
}

impl Source for TestPatternSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        Some(self.frame_for(self.key()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn the_pattern_frame_is_reused_until_its_key_changes() {
        let mut src = TestPatternSource::new(64, 64);
        let key = PatternKey {
            width: 64,
            height: 64,
            pos: 7,
        };
        let a = src.frame_for(key);
        let b = src.frame_for(key);
        assert!(
            Arc::ptr_eq(&a.data, &b.data),
            "the same picture was generated twice"
        );
        assert_eq!(a.data, b.data);

        // A new size (or a moved sweep) is a different picture.
        let wider = PatternKey {
            width: 128,
            height: 64,
            pos: 7,
        };
        let c = src.frame_for(wider);
        assert!(
            !Arc::ptr_eq(&a.data, &c.data),
            "a size change reused the frame"
        );
        assert_eq!((c.width, c.height), (128, 64));
        assert_eq!(c.data.len(), 128 * 64 * 4);
    }

    #[test]
    fn the_cached_frame_is_the_picture_the_old_generator_drew() {
        let mut src = TestPatternSource::new(64, 48);
        let key = PatternKey {
            width: 64,
            height: 48,
            pos: 11,
        };
        let got = src.frame_for(key);
        let plain = bars(64, 48);
        // The bars with a 4-pixel white sweep at x = 11..15, exactly as before caching.
        assert_eq!(
            &got.data[(20 * 64 + 11) * 4..(20 * 64 + 11) * 4 + 4],
            &[255, 255, 255, 255]
        );
        let at = |x: usize| (20 * 64 + x) * 4..(20 * 64 + x) * 4 + 4;
        assert_eq!(&got.data[at(10)], &plain[at(10)], "before the sweep");
        assert_eq!(&got.data[at(15)], &plain[at(15)], "after the sweep");
    }

    #[test]
    fn two_calls_in_a_row_share_the_frame() {
        // 16 pixels wide: the sweep needs a third of a second to move a pixel, so two calls
        // back to back draw the same picture.
        let mut src = TestPatternSource::new(16, 16);
        let a = src.latest_frame().expect("a frame");
        let b = src.latest_frame().expect("a frame");
        assert!(
            Arc::ptr_eq(&a.data, &b.data),
            "a repeated call re-uploaded the pattern"
        );
    }
}
