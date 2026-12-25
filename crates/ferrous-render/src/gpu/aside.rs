//! Pictures drawn beside the program: Studio Mode's pane, the Multiview tiles, a watched source.
//!
//! Each is composed on the GPU into one scratch canvas and leaves it small. The window samples the
//! result directly when it shares the device; otherwise only the small picture is read back, a frame
//! or two later, and nothing ever waits for it. The program canvas, its caches and its read-backs are
//! not touched, so an open pane costs the program nothing. An unchanged picture is not drawn again.
use super::*;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Weak;

/// Which side picture. Each keeps its own target and remembers what it last drew.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AsideKind {
    /// Studio Mode's preview pane.
    Studio,
    /// One scene's Multiview tile.
    Thumb(u32),
    /// One source on its own (projector, screenshot, crop view, Add Source).
    Watch,
}

impl AsideKind {
    /// Pictures of one group draw in turns and share one set of uploaded textures.
    fn group(self) -> usize {
        match self {
            Self::Studio => 0,
            Self::Thumb(_) => 1,
            Self::Watch => 2,
        }
    }
}

/// How the picture leaves the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsideSize {
    /// The whole canvas, scaled down to this width.
    Width(u32),
    /// The canvas's top left corner, pixel for pixel.
    Corner(u32, u32),
}

/// A finished side picture that came back to the CPU (RGBA, opaque).
pub struct AsidePixels {
    pub kind: AsideKind,
    /// The caller's own mark, as given with the composition.
    pub tag: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// One remembered layer. The picture is held weakly: that is enough to know it again, and keeps
/// neither pixels nor a capture's texture alive.
struct Input {
    picture: Weak<Vec<u8>>,
    size: (u32, u32),
    transform: Transform,
    filters: Vec<crate::filters::GpuFilter>,
}

impl Input {
    fn of(l: &Layer<'_>) -> Self {
        Self {
            picture: Arc::downgrade(l.frame.identity()),
            size: (l.frame.width, l.frame.height),
            transform: l.transform,
            filters: l.filters.to_vec(),
        }
    }

    fn matches(&self, l: &Layer<'_>) -> bool {
        std::ptr::eq(self.picture.as_ptr(), Arc::as_ptr(l.frame.identity()))
            && self.size == (l.frame.width, l.frame.height)
            && self.transform == l.transform
            && self.filters.as_slice() == l.filters
    }
}

const WAITING: u8 = 0;
const READY: u8 = 1;
const FAILED: u8 = 2;

/// A read-back on its way.
struct Reading {
    done: Arc<AtomicU8>,
    tag: u64,
}

struct Aside {
    size: AsideSize,
    width: u32,
    height: u32,
    pass: Option<PreviewPass>,
    generation: u64,
    read: Option<wgpu::Buffer>,
    reading: Option<Reading>,
    inputs: Vec<Input>,
    sprites: Vec<SpriteKey>,
    tag: u64,
    drawn: bool,
}

#[derive(Default)]
pub(super) struct Asides {
    all: HashMap<AsideKind, Aside>,
    canvas: Option<(wgpu::Texture, wgpu::TextureView)>,
    /// Uploaded textures and capture frames per [`AsideKind::group`].
    used: [Vec<usize>; 3],
    held: [Vec<Arc<ferrous_core::SharedFrame>>; 3],
}

impl Asides {
    /// Whether a side picture still uses this uploaded texture.
    pub(super) fn uses(&self, key: usize) -> bool {
        self.used.iter().any(|u| u.contains(&key))
    }
}

fn padded(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

impl GpuCompositor {
    /// Draws one side picture unless it would come out the same as the last one.
    ///
    /// Returns the texture (and its generation) when the window can sample it directly. Otherwise
    /// the pixels come from [`Self::take_asides`] once they have arrived; until then further
    /// pictures of this kind are skipped rather than queued.
    pub fn compose_aside(
        &mut self,
        kind: AsideKind,
        tag: u64,
        layers: &[Layer<'_>],
        sprites: &[crate::Sprite],
        size: AsideSize,
    ) -> Option<(wgpu::Texture, u64)> {
        let canvas = (self.width, self.height);
        let shown = self.on_window && kind == AsideKind::Studio;
        let mut aside = self.asides.all.remove(&kind);
        if aside.as_ref().is_some_and(|a| a.size != size) {
            aside = None;
        }
        if let Some(a) = &aside {
            let same = a.drawn
                && a.tag == tag
                && a.inputs.len() == layers.len()
                && a.inputs.iter().zip(layers).all(|(i, l)| i.matches(l))
                && a.sprites.len() == sprites.len()
                && a.sprites.iter().zip(sprites).all(|(k, s)| k.matches(s));
            if same || a.reading.is_some() {
                self.asides.all.extend(aside.map(|a| (kind, a)));
                return None;
            }
        }
        if self.asides.canvas.is_none() {
            self.asides.canvas = Some(self.aside_canvas(canvas));
        }
        let (target, view) = self.asides.canvas.clone().expect("made above");
        let mut a = aside.unwrap_or_else(|| {
            let (width, height, pass) = match size {
                AsideSize::Width(w) => {
                    let w = w.clamp(16, canvas.0.max(16)).min(canvas.0);
                    let h =
                        (u64::from(canvas.1) * u64::from(w) / u64::from(canvas.0.max(1))).max(1);
                    let format = wgpu::TextureFormat::Rgba8Unorm;
                    let pipeline = self
                        .preview_pipeline
                        .get_or_insert_with(|| PreviewPipeline::new(&self.device, format));
                    let pass = PreviewPass::new(&self.device, pipeline, &target, w, h as u32);
                    (w, h as u32, Some(pass))
                }
                AsideSize::Corner(w, h) => (w.clamp(1, canvas.0), h.clamp(1, canvas.1), None),
            };
            Aside {
                size,
                width,
                height,
                pass,
                generation: next_window_preview_generation(),
                read: None,
                reading: None,
                inputs: Vec::new(),
                sprites: Vec::new(),
                tag,
                drawn: false,
            }
        });

        // Upload and filter with this group's own set of textures and capture frames.
        let group = kind.group();
        std::mem::swap(&mut self.side_used, &mut self.asides.used[group]);
        std::mem::swap(&mut self.side_held, &mut self.asides.held[group]);
        self.side_held.clear();
        self.side_preparing = true;
        let (groups, _, inputs) = self.prepare_mode(layers, sprites, true, false, canvas);
        self.side_preparing = false;
        self.scratch.inputs = inputs;
        std::mem::swap(&mut self.side_used, &mut self.asides.used[group]);
        std::mem::swap(&mut self.side_held, &mut self.asides.held[group]);

        let mut enc = self.device.create_command_encoder(&Default::default());
        self.record_scratch(&mut enc, &groups, &view);
        self.scratch.groups = groups;
        if let Some(pass) = &a.pass {
            draw_preview(&mut self.pipe, pass, &mut enc, None);
        }
        if shown {
            if let Some(pass) = &a.pass {
                leave_readable(&mut enc, &pass.tex);
            }
        } else {
            let row = padded(a.width);
            let bytes = u64::from(row) * u64::from(a.height);
            let read = a
                .read
                .get_or_insert_with(|| map_buffer(&self.device, "side picture", bytes));
            match &a.pass {
                Some(pass) => pass.copy_out(&mut enc, read, row),
                None => enc.copy_texture_to_buffer(
                    target.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: read,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(row),
                            rows_per_image: Some(a.height),
                        },
                    },
                    wgpu::Extent3d {
                        width: a.width,
                        height: a.height,
                        depth_or_array_layers: 1,
                    },
                ),
            }
        }
        self.queue.submit([enc.finish()]);
        super::settle(&self.queue);
        if !shown {
            let done = Arc::new(AtomicU8::new(WAITING));
            let flag = done.clone();
            if let Some(read) = &a.read {
                read.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                    flag.store(if r.is_ok() { READY } else { FAILED }, Ordering::Release);
                });
            }
            a.reading = Some(Reading { done, tag });
        }
        a.inputs.clear();
        a.inputs.extend(layers.iter().map(Input::of));
        a.sprites.clear();
        a.sprites.extend(sprites.iter().map(SpriteKey::of));
        a.tag = tag;
        a.drawn = true;
        let out = a
            .pass
            .as_ref()
            .filter(|_| shown)
            .map(|p| (p.tex.clone(), a.generation));
        self.asides.all.insert(kind, a);
        out
    }

    /// The side pictures that have come back since the last call. Never waits.
    pub fn take_asides(&mut self) -> Vec<AsidePixels> {
        if !self.asides.all.values().any(|a| a.reading.is_some()) {
            return Vec::new();
        }
        let _ = self.device.poll(wgpu::PollType::Poll);
        let mut out = Vec::new();
        for (&kind, a) in &mut self.asides.all {
            let state = a
                .reading
                .as_ref()
                .map_or(WAITING, |r| r.done.load(Ordering::Acquire));
            if state == WAITING {
                continue;
            }
            let Some((reading, read)) = a.reading.take().zip(a.read.as_ref()) else {
                continue;
            };
            if state == FAILED {
                a.read = None;
                a.drawn = false;
                continue;
            }
            if let Ok(data) = read.slice(..).get_mapped_range() {
                let line = a.width as usize * 4;
                let mut rgba = Vec::with_capacity(line * a.height as usize);
                for row in data
                    .chunks(padded(a.width) as usize)
                    .take(a.height as usize)
                {
                    if a.pass.is_some() {
                        rgba.extend_from_slice(&row[..line]);
                    } else {
                        // Straight from the canvas, which is BGRA.
                        for px in row[..line].as_chunks::<4>().0 {
                            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                        }
                    }
                }
                out.push(AsidePixels {
                    kind,
                    tag: reading.tag,
                    width: a.width,
                    height: a.height,
                    rgba,
                });
            }
            read.unmap();
            // Drawn and copied: give the capture its textures back now, not at the next picture.
            self.asides.held[kind.group()].clear();
        }
        out
    }

    /// Lets go of the side pictures `keep` does not want, and of everything once none is left.
    pub fn keep_asides(&mut self, keep: impl Fn(AsideKind) -> bool) {
        if self.asides.all.is_empty() {
            return;
        }
        self.asides.all.retain(|k, _| keep(*k));
        for group in 0..self.asides.used.len() {
            if !self.asides.all.keys().any(|k| k.group() == group) {
                self.asides.held[group].clear();
                // The next program picture returns these to the spare pool.
                self.asides.used[group].clear();
            }
        }
        if self.asides.all.is_empty() {
            self.asides = Asides::default();
        }
    }

    fn aside_canvas(&self, (width, height): (u32, u32)) -> (wgpu::Texture, wgpu::TextureView) {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("side canvas"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&Default::default());
        (texture, view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(bgra: [u8; 4]) -> VideoFrame {
        VideoFrame::new(64, 64, bgra.repeat(64 * 64))
    }

    fn arrive(g: &mut GpuCompositor) -> Vec<AsidePixels> {
        for _ in 0..500 {
            let got = g.take_asides();
            if !got.is_empty() {
                return got;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the side picture never arrived");
    }

    #[test]
    fn side_pictures_arrive_and_leave_the_program_alone() {
        let Ok(mut g) = GpuCompositor::new(64, 64) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (red, blue) = (picture([0, 0, 255, 255]), picture([255, 0, 0, 255]));
        let layer = |frame| Layer {
            frame,
            transform: Transform::default(),
            filters: &[],
        };
        let before = g.compose(&[layer(&red)]);
        let size = AsideSize::Width(32);
        g.compose_aside(AsideKind::Studio, 7, &[layer(&blue)], &[], size);
        // One on its way: the next is skipped, not queued.
        g.compose_aside(AsideKind::Studio, 8, &[layer(&red)], &[], size);
        let got = arrive(&mut g);
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].tag, got[0].width, got[0].height), (7, 32, 32));
        assert_eq!(got[0].rgba[..4], [0, 0, 255, 255]);
        // Unchanged: nothing is drawn and nothing comes back.
        let passes = g.pipe.compose_passes;
        g.compose_aside(AsideKind::Studio, 7, &[layer(&blue)], &[], size);
        assert_eq!(g.pipe.compose_passes, passes);
        assert!(g.take_asides().is_empty());
        // The corner comes back pixel for pixel, in the window's order.
        g.compose_aside(
            AsideKind::Watch,
            1,
            &[layer(&red)],
            &[],
            AsideSize::Corner(5, 3),
        );
        let got = arrive(&mut g);
        assert_eq!((got[0].width, got[0].height), (5, 3));
        assert_eq!(got[0].rgba, [255, 0, 0, 255].repeat(15));
        assert_eq!(g.compose(&[layer(&red)]).data, before.data);
        g.keep_asides(|_| false);
        assert!(g.asides.all.is_empty() && g.asides.canvas.is_none());
    }
}
