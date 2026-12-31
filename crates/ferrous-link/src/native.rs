//! Decoding Ferrous Link's hardware stream inside Ferrous, with no FFmpeg process: the transport
//! stream is split into pictures here ([`crate::tsdemux`]) and handed to Windows' own decoder
//! (Media Foundation, which decodes on the GPU's video engine through DXVA). The picture comes back
//! as NV12 and goes into the same timeline the FFmpeg path fills.
//!
//! Anything that goes wrong (no hardware decoder for the codec, a driver refusing the stream, a
//! different size than announced) is reported through [`NativeDecoder::failed`], and the receiver
//! falls back to the FFmpeg process, so this can only ever make the common case cheaper. Keeping a
//! picture on the compositor's GPU is not part of that contract: [`crate::gpu_path`] decides it for
//! every picture, so a picture whose GPU publication fails costs its read-back and nothing else.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crossbeam_channel::{bounded, Sender};
use ferrous_core::VideoFrame;
use parking_lot::Mutex;

use crate::receiver::Timeline;
use crate::receiver::{PlayOut, ReceiverStats};
use crate::tsdemux::{AccessUnit, Demuxer};

/// A decoded picture: NV12 in memory, or already a shared GPU texture (see [`crate::gpu_ring`]).
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Decoded {
    Nv12(Vec<u8>),
    Gpu(VideoFrame),
}

/// Decodes one access unit at a time and hands back pictures.
pub trait PictureDecoder {
    /// Decodes `au`; each finished picture is passed to `emit`: NV12 as `w * h * 3 / 2` bytes taken from
    /// `take`, or a GPU frame when the pictures are being kept on the GPU.
    fn decode(
        &mut self,
        au: &AccessUnit,
        take: &mut dyn FnMut(usize) -> Vec<u8>,
        emit: &mut dyn FnMut(Decoded),
    ) -> anyhow::Result<()>;
}

/// Native decoder running on its own thread.
pub struct NativeDecoder {
    /// Transport bytes plus the local receive time of the message that carried them.
    tx: Option<Sender<(Vec<u8>, u64)>>,
    thread: Option<JoinHandle<()>>,
    /// Set when the decoder gave up; the caller should switch to FFmpeg.
    pub failed: Arc<AtomicBool>,
    pub why: Arc<Mutex<String>>,
}

impl NativeDecoder {
    /// Starts the decoder thread.
    pub fn start(
        w: u32,
        h: u32,
        fps: u32,
        timeline: Arc<Mutex<Timeline>>,
        stats: Arc<ReceiverStats>,
        idle: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        let (w, h) = ((w & !1).max(2), (h & !1).max(2));
        anyhow::ensure!(
            crate::codec::frame_bytes(w, h).is_some(),
            "unusable picture size {w}x{h}"
        );
        anyhow::ensure!(
            cfg!(windows),
            "in-process decoding is only available on Windows"
        );
        let (tx, rx) = bounded::<(Vec<u8>, u64)>(256);
        let failed = Arc::new(AtomicBool::new(false));
        let why = Arc::new(Mutex::new(String::new()));
        let (f2, why2) = (failed.clone(), why.clone());
        let thread = thread::Builder::new()
            .name("link-native-dec".into())
            .spawn(move || {
                // L17: the in-process hardware decoder is decode-side work (default below-normal;
                // `FERROUS_LINK_DECODE_PRIORITY=normal` turns it off).
                crate::receiver::apply_decode_priority();
                let result = run(rx, w, h, fps, &timeline, &stats, &idle, &mut |codec| {
                    make_decoder(codec, w, h)
                });
                if let Err(e) = result {
                    *why2.lock() = format!("{e:#}");
                    f2.store(true, Ordering::Relaxed);
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
            failed,
            why,
        })
    }

    /// Hands on bytes of the transport stream plus the local receive time of the message that
    /// carried them; false once the decoder has stopped.
    pub fn write_at(&self, bytes: &[u8], arrived_us: u64) -> bool {
        self.tx
            .as_ref()
            .is_some_and(|tx| tx.send((bytes.to_vec(), arrived_us)).is_ok())
    }
}

impl Drop for NativeDecoder {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(windows)]
fn make_decoder(
    codec: crate::tsdemux::VideoCodec,
    w: u32,
    h: u32,
) -> anyhow::Result<Box<dyn PictureDecoder>> {
    Ok(Box::new(crate::mfdec::MfDecoder::new(codec, w, h)?))
}

#[cfg(not(windows))]
fn make_decoder(
    _: crate::tsdemux::VideoCodec,
    _: u32,
    _: u32,
) -> anyhow::Result<Box<dyn PictureDecoder>> {
    anyhow::bail!("in-process decoding is only available on Windows")
}

/// The decoding thread's loop: bytes in, pictures into the timeline. `make` builds the decoder for
/// the codec the stream turns out to carry (known once its tables arrive).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    rx: crossbeam_channel::Receiver<(Vec<u8>, u64)>,
    w: u32,
    h: u32,
    fps: u32,
    timeline: &Mutex<Timeline>,
    stats: &ReceiverStats,
    idle: &AtomicBool,
    make: &mut dyn FnMut(crate::tsdemux::VideoCodec) -> anyhow::Result<Box<dyn PictureDecoder>>,
) -> anyhow::Result<()> {
    let len = w as usize * h as usize * 3 / 2;
    let mut demux = Demuxer::new();
    let mut pool = ferrous_core::FramePool::default();
    let mut play = PlayOut::new(fps);
    let mut decoder: Option<(crate::tsdemux::VideoCodec, Box<dyn PictureDecoder>)> = None;
    let mut error: Option<anyhow::Error> = None;
    for (bytes, arrived) in rx {
        let mut units = Vec::new();
        demux.push(&bytes, &mut |u| units.push(u));
        for au in units {
            // C5b: nothing is drawing the stream, so give the decoder's NV12 frame pool back. This
            // is between access units, so no decode is holding a buffer; the pictures already
            // published are Arc'd in the timeline and keep their own memory alive.
            if idle.load(Ordering::Relaxed) {
                let (frames, bytes) = pool.clear();
                stats.record_native_pool(frames, bytes);
            }
            if decoder.as_ref().is_none_or(|(c, _)| *c != au.codec) {
                decoder = Some((au.codec, make(au.codec)?));
            }
            let dec = &mut decoder.as_mut().expect("made above").1;
            let pool = &mut pool;
            let mut frames = Vec::new();
            let r = dec.decode(&au, &mut |n| pool.take(n).0, &mut |v| frames.push(v));
            for d in frames {
                match d {
                    Decoded::Nv12(v) => {
                        debug_assert_eq!(v.len(), len);
                        let nv12 = Arc::new(v);
                        pool.track_buffer(&nv12);
                        play.push(timeline, stats, VideoFrame::from_nv12(w, h, nv12), arrived);
                    }
                    Decoded::Gpu(f) => play.push(timeline, stats, f, arrived),
                }
            }
            if let Err(e) = r {
                error = Some(e);
                break;
            }
        }
        if let Some(e) = error.take() {
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsdemux::VideoCodec;
    use std::process::Command;

    /// A decoder that "decodes" every picture into a flat frame, so the plumbing (bytes in, demuxed
    /// pictures, frames into the timeline) is checked without a GPU.
    struct Fake {
        n: u8,
        seen: Arc<Mutex<Vec<usize>>>,
    }
    impl PictureDecoder for Fake {
        fn decode(
            &mut self,
            au: &AccessUnit,
            take: &mut dyn FnMut(usize) -> Vec<u8>,
            emit: &mut dyn FnMut(Decoded),
        ) -> anyhow::Result<()> {
            self.seen.lock().push(au.data.len());
            self.n = self.n.wrapping_add(1);
            let mut v = take(16 * 16 * 3 / 2);
            v.resize(16 * 16 * 3 / 2, 0);
            v.fill(self.n);
            emit(Decoded::Nv12(v));
            Ok(())
        }
    }

    #[test]
    fn a_real_stream_becomes_frames_in_the_timeline() {
        let dir = std::env::temp_dir().join(format!("ferrous-native-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("a.ts");
        let Ok(st) = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=30",
                "-t",
                "1",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-g",
                "30",
                "-f",
                "mpegts",
                "-flush_packets",
                "1",
            ])
            .arg(&ts)
            .status()
        else {
            eprintln!("no ffmpeg; skipping");
            return;
        };
        assert!(st.success());
        let bytes = std::fs::read(&ts).unwrap();
        let (tx, rx) = crossbeam_channel::bounded(1024);
        for c in bytes.chunks(1316) {
            tx.send((c.to_vec(), 0)).unwrap();
        }
        drop(tx);
        let timeline = Arc::new(Mutex::new(Timeline::new()));
        let stats = Arc::new(ReceiverStats::default());
        let idle = AtomicBool::new(false);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        run(rx, 16, 16, 30, &timeline, &stats, &idle, &mut |c| {
            assert_eq!(c, VideoCodec::H264);
            Ok(Box::new(Fake {
                n: 0,
                seen: s2.clone(),
            }))
        })
        .unwrap();
        assert!(seen.lock().len() >= 29, "{} pictures", seen.lock().len());
        assert_eq!(
            stats.frames.load(Ordering::Relaxed) as usize,
            seen.lock().len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_decoder_error_stops_the_loop_with_the_reason() {
        struct Broken;
        impl PictureDecoder for Broken {
            fn decode(
                &mut self,
                _: &AccessUnit,
                _: &mut dyn FnMut(usize) -> Vec<u8>,
                _: &mut dyn FnMut(Decoded),
            ) -> anyhow::Result<()> {
                anyhow::bail!("driver said no")
            }
        }
        let dir = std::env::temp_dir().join(format!("ferrous-native-test2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("a.ts");
        let Ok(st) = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=30",
                "-t",
                "1",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-f",
                "mpegts",
            ])
            .arg(&ts)
            .status()
        else {
            return;
        };
        assert!(st.success());
        let (tx, rx) = crossbeam_channel::bounded(1024);
        for c in std::fs::read(&ts).unwrap().chunks(1316) {
            tx.send((c.to_vec(), 0)).unwrap();
        }
        drop(tx);
        let timeline = Arc::new(Mutex::new(Timeline::new()));
        let stats = Arc::new(ReceiverStats::default());
        let idle = AtomicBool::new(false);
        let err = run(rx, 16, 16, 30, &timeline, &stats, &idle, &mut |_| {
            Ok(Box::new(Broken))
        })
        .unwrap_err();
        assert!(format!("{err:#}").contains("driver said no"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// C5(b): the native decoder's pool is a pool of Arcs, so the clear only frees buffers no
    /// consumer holds; a picture still held by the timeline is left alive and simply forgotten.
    #[test]
    fn clearing_the_native_pool_counts_only_the_pictures_nobody_holds() {
        let stats = ReceiverStats::default();
        let mut pool = ferrous_core::FramePool::default();
        let frame = VideoFrame::from_nv12(16, 16, Arc::new(vec![0u8; 16 * 16 * 3 / 2]));
        pool.track_buffer(frame.identity());
        let held = frame.clone();
        drop(frame);
        // `held` still references the picture: the pool must not claim it was released.
        let (frames, bytes) = pool.clear();
        stats.record_native_pool(frames, bytes);
        assert_eq!(frames, 0, "a picture the consumer holds is not a release");
        assert_eq!(stats.native_pool_frames_released.load(Ordering::Relaxed), 0);
        drop(held);

        // Now only the pool references it (a fresh picture, tracked again).
        let frame = VideoFrame::from_nv12(16, 16, Arc::new(vec![0u8; 16 * 16 * 3 / 2]));
        pool.track_buffer(frame.identity());
        drop(frame);
        let (frames, bytes) = pool.clear();
        stats.record_native_pool(frames, bytes);
        assert_eq!(frames, 1);
        assert!(bytes >= 16 * 16 * 3 / 2);
        assert_eq!(stats.native_pool_frames_released.load(Ordering::Relaxed), 1);
    }
}
