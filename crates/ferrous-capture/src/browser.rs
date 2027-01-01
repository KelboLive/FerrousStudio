//! Browser source: a headless Chromium-family browser (Microsoft Edge is on
//! every Windows 10/11 PC) driven over the Chrome DevTools Protocol.
//! Frames come from `Page.startScreencast` with a transparent page background,
//! so overlays composite like they do in OBS.
//!
//! Screencast frames are lossless PNG while a page may have transparency.
//! Once a page has proved fully opaque, the source asks for JPEG instead:
//! Chromium's JPEG is cheaper to decode than PNG, and its RGB output reaches
//! BGRA in one pass
//! with no intermediate RGBA buffer. A transparent page
//! keeps the lossless format, because JPEG cannot carry the page background's
//! alpha. Identical encoded frames are dropped before base64/image decoding,
//! so a static page costs (almost) nothing after its first frame.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Cursor};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine as _;
use ferrous_core::{FramePool, VideoFrame};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

use crate::Source;

/// Finds Edge or Chrome. `FERROUS_BROWSER` overrides.
pub fn find_browser() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("FERROUS_BROWSER") {
        return Some(PathBuf::from(p));
    }
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ]
    } else {
        &[
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
        ]
    };
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

type Ws = WebSocket<TcpStream>;

struct Cdp {
    ws: Ws,
    next_id: u64,
    /// What the browser said by itself while [`Self::call`] waited for an answer, oldest first.
    early: std::collections::VecDeque<Value>,
}

/// How long a command may take. A PC that needs longer is in no state to be asked for more.
const ANSWER: Duration = Duration::from_secs(15);

impl Cdp {
    /// Connects to a browser. Every wait has an end: a browser that is stuck accepts a connection and
    /// then says nothing.
    fn connect(ws_url: &str) -> anyhow::Result<Self> {
        let addr = address(ws_url).ok_or_else(|| anyhow::anyhow!("bad address {ws_url}"))?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        stream.set_nodelay(true)?;
        // A browser that has only just started on a busy PC can take longer than it does later.
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        // A picture is one message, and a detailed 4K one is larger than the 16 MB allowed by default.
        let config = WebSocketConfig::default()
            .max_message_size(Some(128 << 20))
            .max_frame_size(Some(128 << 20));
        let (ws, _) = tungstenite::client::client_with_config(ws_url, stream, Some(config))
            .map_err(|e| anyhow::anyhow!("the browser didn't answer: {e}"))?;
        ws.get_ref()
            .set_read_timeout(Some(Duration::from_millis(200)))?;
        Ok(Self {
            ws,
            next_id: 0,
            early: std::collections::VecDeque::new(),
        })
    }

    fn send(&mut self, session: Option<&str>, method: &str, params: Value) -> anyhow::Result<u64> {
        self.next_id += 1;
        let mut msg = json!({ "id": self.next_id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.ws.send(Message::text(msg.to_string()))?;
        Ok(self.next_id)
    }

    /// Sends a command and waits for its result. Events received meanwhile are kept for the next
    /// [`Self::read`]: a page's first picture or the news that it crashed may be among them, and
    /// neither is sent twice.
    fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let id = self.send(session, method, params)?;
        let deadline = Instant::now() + ANSWER;
        while Instant::now() < deadline {
            let msg = match self.ws.read() {
                Ok(m) => m,
                Err(tungstenite::Error::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue
                }
                Err(e) => return Err(e.into()),
            };
            let Message::Text(t) = msg else { continue };
            let v: Value = serde_json::from_str(&t)?;
            if v["id"].as_u64() == Some(id) {
                if let Some(err) = v.get("error") {
                    anyhow::bail!("{method}: {err}");
                }
                return Ok(v["result"].clone());
            }
            if v.get("method").is_some() {
                self.early.push_back(v);
            }
        }
        anyhow::bail!("{method}: no reply")
    }

    /// The next thing the browser says, or `None` when it has nothing to say for a moment.
    fn read(&mut self) -> anyhow::Result<Option<Value>> {
        if let Some(v) = self.early.pop_front() {
            return Ok(Some(v));
        }
        match self.ws.read() {
            Ok(Message::Text(t)) => Ok(Some(serde_json::from_str(&t)?)),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// A still asked of the page, until it comes. Chromium forgets the request when the page navigates
/// under it, and never says so; then it is asked again.
#[derive(Default)]
struct Still {
    /// Every request still open. A slow page may answer an early one after it was asked again.
    ids: Vec<u64>,
    since: Option<Instant>,
    asked: Option<Instant>,
}

impl Still {
    const AGAIN: Duration = Duration::from_secs(4);

    fn asked(&mut self, id: u64) {
        let now = Instant::now();
        self.ids.push(id);
        self.since.get_or_insert(now);
        self.asked = Some(now);
    }

    fn open(&self) -> bool {
        !self.ids.is_empty()
    }

    /// Whether `v` answers it, which also closes it.
    fn answered(&mut self, v: &Value) -> bool {
        let yes = v["id"].as_u64().is_some_and(|id| self.ids.contains(&id));
        if yes {
            *self = Self::default();
        }
        yes
    }

    /// How long the page has owed it.
    fn owed(&self) -> Duration {
        self.since.map_or(Duration::ZERO, |t| t.elapsed())
    }

    /// Probably lost by now.
    fn lost(&self) -> bool {
        self.open() && self.asked.is_some_and(|t| t.elapsed() >= Self::AGAIN)
    }

    /// A new page is there: it is alive, and whatever was asked of the old one is gone.
    fn navigated(&mut self) {
        if self.open() {
            self.since = Some(Instant::now());
            self.asked = self.asked.and_then(|t| t.checked_sub(Self::AGAIN));
        }
    }
}

/// Screencast formats. Lossless keeps the page's alpha; JPEG has none.
const LOSSLESS_WEBP: &str = "webp";
const LOSSLESS_PNG: &str = "png";
const JPEG: &str = "jpeg";

/// Consecutive fully opaque lossless frames before the source asks for JPEG. A page that starts
/// with an opaque splash (or is still loading) therefore stays lossless until its real content has
/// painted; a page that animates opaquely switches in well under a second at 60 fps.
const OPAQUE_FRAMES_BEFORE_JPEG: u32 = 8;

/// JPEG quality for an opaque page. Kept high so text and gradients stay close to the lossless
/// picture; quality does not change decode cost, only the payload size.
/// `FERROUS_BROWSER_JPEG_QUALITY` overrides it.
const DEFAULT_JPEG_QUALITY: u8 = 95;

/// One decoded screencast frame plus what the caller needs for stats and the JPEG switch.
struct Decoded {
    frame: VideoFrame,
    /// Every pixel has alpha 255. Only meaningful when the frame was decoded from a lossless
    /// payload with `classify` set; JPEG frames are not classified.
    opaque: bool,
    /// Time in `read_image` (including buffer acquisition), for `FERROUS_CAPTURE_STATS=1`.
    decode_us: u64,
    /// Time converting the decoder's pixels to BGRA (alpha swap or RGB expansion).
    convert_us: u64,
}

/// Drops a screencast frame whose encoded payload is the same as the previous one, before the
/// base64 decode and the image decode. Chromium re-encodes the same picture to the same bytes, so
/// comparing the payload is exact; holding the last base64 string avoids hashing every frame and
/// keeps the comparison a straight `memcmp`.
#[derive(Default)]
struct RepeatFilter {
    last: String,
}

impl RepeatFilter {
    fn is_repeat_owned(&mut self, payload: String) -> bool {
        if self.last == payload {
            return true;
        }
        self.last = payload;
        false
    }

    #[cfg(test)]
    fn is_repeat(&mut self, payload: &str) -> bool {
        if self.last == payload {
            return true;
        }
        self.last.clear();
        self.last.push_str(payload);
        false
    }

    fn reset(&mut self) {
        self.last.clear();
    }
}

/// Base64-decodes `b64` into `buf`, reusing its allocation, and returns the number of bytes used.
fn decode_base64(b64: &str, buf: &mut Vec<u8>) -> Option<usize> {
    // 4 base64 characters carry 3 bytes; the `+ 3` covers a final unpadded group.
    let need = b64.len() / 4 * 3 + 3;
    if buf.len() < need {
        buf.resize(need, 0);
    }
    base64::engine::general_purpose::STANDARD
        .decode_slice(b64, buf.as_mut_slice())
        .ok()
}

/// Decodes one screencast payload (JPEG, PNG or WebP) into BGRA, reusing `pool` for the frame
/// buffer and `rgb` for a decoder that only emits RGB/luma. `classify` asks for transparency
/// detection (only while the stream is lossless and may still switch to JPEG).
fn decode_frame(
    bytes: &[u8],
    pool: &mut FramePool,
    rgb: &mut Vec<u8>,
    png: &mut PngReader,
    classify: bool,
    measure: bool,
) -> Option<Decoded> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Jpeg => decode_with(
            image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes)).ok()?,
            pool,
            rgb,
            classify,
            measure,
        ),
        // Edge screencast PNGs decode faster with the specialized reader. Other PNG
        // layouts still use the general decoder.
        image::ImageFormat::Png => png.decode(bytes, pool, classify, measure).or_else(|| {
            image::codecs::png::PngDecoder::new(Cursor::new(bytes))
                .ok()
                .and_then(|decoder| decode_with(decoder, pool, rgb, classify, measure))
        }),
        image::ImageFormat::WebP => decode_with(
            image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?,
            pool,
            rgb,
            classify,
            measure,
        ),
        _ => None,
    }
}

/// Fast reader for whole-canvas 8-bit RGBA PNGs emitted by Edge screencast.
struct PngReader {
    inflate: libdeflater::Decompressor,
    /// The compressed stream, when the file has it in several pieces.
    packed: Vec<u8>,
    /// The unpacked rows, still filtered.
    rows: Vec<u8>,
}

impl Default for PngReader {
    fn default() -> Self {
        Self {
            inflate: libdeflater::Decompressor::new(),
            packed: Vec::new(),
            rows: Vec::new(),
        }
    }
}

impl PngReader {
    fn decode(
        &mut self,
        bytes: &[u8],
        pool: &mut FramePool,
        classify: bool,
        measure: bool,
    ) -> Option<Decoded> {
        let started = measure.then(Instant::now);
        let (w, h) = self.unpack(bytes)?;
        let line = w as usize * 4;
        let (mut buf, _) = pool.take(line * h as usize);
        let mut all = 0xffu8;
        let mut done = 0;
        for (row, dst_start) in self.rows.chunks_exact(line + 1).zip((0..).step_by(line)) {
            let (above, rest) = buf.split_at_mut(dst_start);
            let above = &above[dst_start.saturating_sub(line)..];
            all &= unfilter_to_bgra(row[0], &row[1..], above, &mut rest[..line])?;
            done += 1;
        }
        if done != h {
            return None;
        }
        let frame = VideoFrame::new(w, h, buf);
        pool.track(&frame);
        Some(Decoded {
            frame,
            opaque: classify && all == 0xff,
            decode_us: started.map_or(0, |t| t.elapsed().as_micros() as u64),
            convert_us: 0,
        })
    }

    /// Fills `rows` and returns the picture's size.
    fn unpack(&mut self, bytes: &[u8]) -> Option<(u32, u32)> {
        let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
        let mut size = None;
        self.packed.clear();
        let mut whole: Option<&[u8]> = None;
        while let Some((head, tail)) = rest.split_first_chunk::<8>() {
            let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
            let data = tail.get(..len)?;
            match &head[4..] {
                b"IHDR" => {
                    let [a, b, c, d, e, f, g, i, 8, 6, 0, 0, 0] = *data else {
                        return None;
                    };
                    let (w, h) = (
                        u32::from_be_bytes([a, b, c, d]),
                        u32::from_be_bytes([e, f, g, i]),
                    );
                    if w == 0 || h == 0 || w > 16384 || h > 16384 {
                        return None;
                    }
                    size = Some((w, h));
                }
                b"IDAT" => match whole {
                    None => whole = Some(data),
                    Some(first) => {
                        if self.packed.is_empty() {
                            self.packed.extend_from_slice(first);
                        }
                        self.packed.extend_from_slice(data);
                    }
                },
                b"IEND" => break,
                _ => {}
            }
            // Past the data and its checksum.
            rest = tail.get(len + 4..)?;
        }
        let (w, h) = size?;
        let need = (w as usize * 4 + 1) * h as usize;
        self.rows.resize(need, 0);
        let packed = if self.packed.is_empty() {
            whole?
        } else {
            &self.packed
        };
        // Without the zlib wrapper's checksum: this comes over a local socket from our own browser.
        let packed = packed.get(2..packed.len().checked_sub(4)?)?;
        let got = self
            .inflate
            .deflate_decompress(packed, &mut self.rows)
            .ok()?;
        (got == need).then_some((w, h))
    }
}

/// Undoes one PNG row filter and writes the row as BGRA. `above` is the finished row before it,
/// empty for the first. Returns all the row's alpha values ANDed together, or `None` for a filter
/// that does not exist.
///
/// PNG filters work on each colour by itself, so they can be undone after the swap to BGRA. Whole
/// words and no branches, which the compiler turns into vector code for the first and third filter,
/// the ones Chromium sends.
fn unfilter_to_bgra(filter: u8, src: &[u8], above: &[u8], dst: &mut [u8]) -> Option<u8> {
    fn swapped(s: [u8; 4]) -> u32 {
        let v = u32::from_le_bytes(s);
        (v & 0xff00_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16)
    }
    fn swap(s: [u8; 4]) -> [u8; 4] {
        swapped(s).to_le_bytes()
    }
    /// Four byte additions in one word, none carrying into the next.
    fn add(a: u32, b: u32) -> u32 {
        const LOW: u32 = 0x7f7f_7f7f;
        ((a & LOW) + (b & LOW)) ^ ((a ^ b) & !LOW)
    }
    fn paeth(a: u8, b: u8, c: u8) -> u8 {
        let (x, y, z) = (i16::from(a), i16::from(b), i16::from(c));
        let p = x + y - z;
        let (pa, pb, pc) = ((p - x).abs(), (p - y).abs(), (p - z).abs());
        if pa <= pb && pa <= pc {
            a
        } else if pb <= pc {
            b
        } else {
            c
        }
    }
    let src = src.as_chunks::<4>().0;
    let dst = dst.as_chunks_mut::<4>().0;
    let above = above.as_chunks::<4>().0;
    let first = above.is_empty();
    let up = |x: usize| if first { [0; 4] } else { above[x] };
    let mut left = [0u8; 4];
    match filter {
        2 if !first => {
            for ((d, s), b) in dst.iter_mut().zip(src).zip(above) {
                *d = add(swapped(*s), u32::from_le_bytes(*b)).to_le_bytes();
            }
        }
        0 | 2 => {
            for (d, s) in dst.iter_mut().zip(src) {
                *d = swap(*s);
            }
        }
        1 => {
            for (d, s) in dst.iter_mut().zip(src) {
                let s = swap(*s);
                left = std::array::from_fn(|i| s[i].wrapping_add(left[i]));
                *d = left;
            }
        }
        3 => {
            for (x, (d, s)) in dst.iter_mut().zip(src).enumerate() {
                let (s, b) = (swap(*s), up(x));
                left = std::array::from_fn(|i| {
                    s[i].wrapping_add(((u16::from(left[i]) + u16::from(b[i])) / 2) as u8)
                });
                *d = left;
            }
        }
        4 => {
            let mut corner = [0u8; 4];
            for (x, (d, s)) in dst.iter_mut().zip(src).enumerate() {
                let (s, b) = (swap(*s), up(x));
                left = std::array::from_fn(|i| s[i].wrapping_add(paeth(left[i], b[i], corner[i])));
                corner = b;
                *d = left;
            }
        }
        _ => return None,
    }
    Some(
        (dst.iter()
            .fold(u32::MAX, |all, d| all & u32::from_le_bytes(*d))
            >> 24) as u8,
    )
}

/// Decodes with an `image` decoder straight into a recycled BGRA buffer. RGBA payloads are
/// decoded into the frame buffer and have R/B swapped in place (one pass); RGB payloads are
/// decoded into the reused `rgb` scratch and expanded to BGRA (one pass); JPEG therefore needs
/// no intermediate RGBA copy at all.
fn decode_with<D: image::ImageDecoder>(
    decoder: D,
    pool: &mut FramePool,
    rgb: &mut Vec<u8>,
    classify: bool,
    measure: bool,
) -> Option<Decoded> {
    use image::ColorType;

    let (w, h) = decoder.dimensions();
    let (w, h) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
    let pixels = w.checked_mul(h)?;
    if pixels == 0 {
        return None;
    }
    let started = measure.then(Instant::now);
    let decoded = |started: Option<Instant>| {
        started.map_or(0, |t| {
            u64::try_from(t.elapsed().as_micros()).unwrap_or(u64::MAX)
        })
    };

    match decoder.color_type() {
        ColorType::Rgba8 => {
            // The frame buffer is the decode target: no separate RGBA allocation and no copy.
            let (mut buf, _) = pool.take(pixels.checked_mul(4)?);
            decoder.read_image(buf.as_mut_slice()).ok()?;
            let decode_us = decoded(started);
            let convert_started = measure.then(Instant::now);
            let mut all = u32::MAX;
            for px in buf.as_chunks_mut::<4>().0.iter_mut() {
                let v = u32::from_le_bytes(*px);
                all &= v;
                *px = ((v & 0xff00_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16)).to_le_bytes();
            }
            let opaque = all >> 24 == 0xff;
            let convert_us = decoded(convert_started);
            let frame = VideoFrame::new(w as u32, h as u32, buf);
            pool.track(&frame);
            Some(Decoded {
                frame,
                opaque: classify && opaque,
                decode_us,
                convert_us,
            })
        }
        ColorType::Rgb8 => {
            let n = pixels.checked_mul(3)?;
            rgb.resize(n, 0);
            decoder.read_image(&mut rgb[..n]).ok()?;
            let decode_us = decoded(started);
            let convert_started = measure.then(Instant::now);
            let (mut buf, _) = pool.take(pixels.checked_mul(4)?);
            for (dst, src) in buf
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(rgb[..n].as_chunks::<3>().0)
            {
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = 255;
            }
            let convert_us = decoded(convert_started);
            let frame = VideoFrame::new(w as u32, h as u32, buf);
            pool.track(&frame);
            Some(Decoded {
                frame,
                // Every pixel of an RGB image is opaque.
                opaque: classify,
                decode_us,
                convert_us,
            })
        }
        ColorType::L8 => {
            let n = pixels;
            rgb.resize(n, 0);
            decoder.read_image(&mut rgb[..n]).ok()?;
            let decode_us = decoded(started);
            let convert_started = measure.then(Instant::now);
            let (mut buf, _) = pool.take(pixels.checked_mul(4)?);
            for (dst, &gray) in buf.as_chunks_mut::<4>().0.iter_mut().zip(&rgb[..n]) {
                dst[0] = gray;
                dst[1] = gray;
                dst[2] = gray;
                dst[3] = 255;
            }
            let convert_us = decoded(convert_started);
            let frame = VideoFrame::new(w as u32, h as u32, buf);
            pool.track(&frame);
            Some(Decoded {
                frame,
                opaque: classify,
                decode_us,
                convert_us,
            })
        }
        ColorType::La8 => {
            let n = pixels.checked_mul(2)?;
            rgb.resize(n, 0);
            decoder.read_image(&mut rgb[..n]).ok()?;
            let decode_us = decoded(started);
            let convert_started = measure.then(Instant::now);
            let (mut buf, _) = pool.take(pixels.checked_mul(4)?);
            let mut opaque = true;
            for (dst, src) in buf
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(rgb[..n].as_chunks::<2>().0)
            {
                dst[0] = src[0];
                dst[1] = src[0];
                dst[2] = src[0];
                dst[3] = src[1];
                if classify && src[1] != 255 {
                    opaque = false;
                }
            }
            let convert_us = decoded(convert_started);
            let frame = VideoFrame::new(w as u32, h as u32, buf);
            pool.track(&frame);
            Some(Decoded {
                frame,
                opaque: classify && opaque,
                decode_us,
                convert_us,
            })
        }
        // Chromium's screencast only produces 8-bit JPEG/PNG/WebP; anything else falls back to
        // the lossless format rather than growing a second decode path here.
        _ => None,
    }
}

/// The viewport geometry Chromium reports with every screencast frame. CDP screencast frames are
/// whole-viewport images: the protocol has no dirty rectangles (only `offsetTop` and the scroll
/// offsets), so a changed sub-rect still costs a full decode/upload. The metadata is used as a
/// size hint for the scratch buffers (so a size change does not reallocate mid-decode) and to log
/// the delivered geometry. The emulation pins `deviceScaleFactor` to 1, so the DIP size is the
/// frame's pixel size; `pageScaleFactor` (pinch zoom) changes the content inside the viewport, not
/// the delivered image size, so it is logged but not multiplied in.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FrameGeometry {
    device_width: u32,
    device_height: u32,
    page_scale: f32,
    offset_top: f32,
    scroll_x: f32,
    scroll_y: f32,
}

impl FrameGeometry {
    fn from_metadata(m: &Value) -> Option<Self> {
        Some(Self {
            device_width: m["deviceWidth"].as_f64()?.max(0.0).round() as u32,
            device_height: m["deviceHeight"].as_f64()?.max(0.0).round() as u32,
            page_scale: m["pageScaleFactor"].as_f64().unwrap_or(1.0) as f32,
            // Chromium reports the viewport's top offset and scroll position, not a dirty rect.
            offset_top: m["offsetTop"].as_f64().unwrap_or(0.0) as f32,
            scroll_x: m["scrollOffsetX"].as_f64().unwrap_or(0.0) as f32,
            scroll_y: m["scrollOffsetY"].as_f64().unwrap_or(0.0) as f32,
        })
    }

    /// Pixel size the screencast is expected to deliver, capped by the source's `maxWidth`/
    /// `maxHeight` (Chromium scales the viewport down to fit). Only a hint: the decoder's own
    /// dimensions remain authoritative.
    fn pixel_size(self, max_width: u32, max_height: u32) -> (u32, u32) {
        let (w, h) = (self.device_width, self.device_height);
        if w == 0 || h == 0 {
            return (max_width, max_height);
        }
        let fit = (max_width as f32 / w as f32)
            .min(max_height as f32 / h as f32)
            .min(1.0);
        (
            ((w as f32 * fit).round() as u32).max(1),
            ((h as f32 * fit).round() as u32).max(1),
        )
    }
}

/// Grows the reusable scratch buffers to the size the next frame is expected to have. Reserving
/// (rather than resizing) leaves the decode path to set the exact length it writes.
fn reserve_scratch(rgb: &mut Vec<u8>, hint: (u32, u32)) {
    if let Some(need) = (hint.0 as usize)
        .checked_mul(hint.1 as usize)
        .and_then(|n| n.checked_mul(3))
    {
        rgb.reserve(need.saturating_sub(rgb.len()));
    }
}

/// Screencast counters for `FERROUS_CAPTURE_STATS=1`. Nothing here runs when the stats are off.
struct BrowserStats {
    on: bool,
    frames: u64,
    repeats: u64,
    snapshots: u64,
    decoded: u64,
    failed: u64,
    bytes: u64,
    decode_us: u64,
    convert_us: u64,
    max_decode_us: u64,
    last_size: (u32, u32),
    last_log: Option<Instant>,
}

impl BrowserStats {
    fn new(on: bool) -> Self {
        Self {
            on,
            frames: 0,
            repeats: 0,
            snapshots: 0,
            decoded: 0,
            failed: 0,
            bytes: 0,
            decode_us: 0,
            convert_us: 0,
            max_decode_us: 0,
            last_size: (0, 0),
            last_log: None,
        }
    }

    fn add(&mut self, decoded: &Decoded) {
        if !self.on {
            return;
        }
        self.decoded += 1;
        self.decode_us += decoded.decode_us;
        self.convert_us += decoded.convert_us;
        self.max_decode_us = self.max_decode_us.max(decoded.decode_us);
        self.last_size = (decoded.frame.width, decoded.frame.height);
    }

    /// Logs one line every [`STATS_INTERVAL`], then starts a new interval.
    fn log(&mut self, hint: (u32, u32), format: &str) {
        if !self.on {
            return;
        }
        let Some(last) = self.last_log else {
            self.last_log = Some(Instant::now());
            return;
        };
        let elapsed = last.elapsed();
        if elapsed < STATS_INTERVAL {
            return;
        }
        self.last_log = Some(Instant::now());
        let per_second = |n: u64| n as f64 / elapsed.as_secs_f64().max(f64::EPSILON);
        let avg_ms = |us: u64, n: u64| {
            if n == 0 {
                0.0
            } else {
                us as f64 / n as f64 / 1000.0
            }
        };
        let (w, h) = if self.last_size == (0, 0) {
            hint
        } else {
            self.last_size
        };
        log::info!(
            "browser: {w}x{h} frames {:.0}/s, decoded {:.0}/s, repeats {:.0}/s, snapshots {}, \
             failed {}, {format}, decode avg {:.2} ms (max {:.2}), convert avg {:.2} ms, {:.0} KB/s",
            per_second(self.frames),
            per_second(self.decoded),
            per_second(self.repeats),
            self.snapshots,
            self.failed,
            avg_ms(self.decode_us, self.decoded),
            self.max_decode_us as f64 / 1000.0,
            avg_ms(self.convert_us, self.decoded),
            self.bytes as f64 / 1024.0 / elapsed.as_secs_f64().max(f64::EPSILON),
        );
        self.frames = 0;
        self.repeats = 0;
        self.snapshots = 0;
        self.decoded = 0;
        self.failed = 0;
        self.bytes = 0;
        self.decode_us = 0;
        self.convert_us = 0;
        self.max_decode_us = 0;
    }
}

/// How often a browser source logs its counters (approximately: the line lands on a frame).
const STATS_INTERVAL: Duration = Duration::from_secs(5);

/// Screencast parameters for `format`. Quality only matters for JPEG; 100 keeps WebP lossless.
fn screencast_params(format: &str, width: u32, height: u32, every_nth: u32) -> Value {
    let quality = if format == JPEG {
        std::env::var("FERROUS_BROWSER_JPEG_QUALITY")
            .ok()
            .and_then(|q| q.parse::<u8>().ok())
            .unwrap_or(DEFAULT_JPEG_QUALITY)
    } else {
        100
    };
    json!({
        "format": format,
        "quality": quality,
        "maxWidth": width,
        "maxHeight": height,
        "everyNthFrame": every_nth,
    })
}

/// Hands over a new picture together with which rows changed. One that came out the same as the last
/// is dropped, so nothing downstream does any work for it.
fn publish(latest: &Mutex<Option<VideoFrame>>, serial: &AtomicU64, mut frame: VideoFrame) {
    // Only this thread replaces it, so it can be compared without holding up a reader.
    let before = latest.lock().clone();
    if before.is_some_and(|b| !frame.compare_with(&b)) {
        return;
    }
    *latest.lock() = Some(frame);
    serial.fetch_add(1, Ordering::Relaxed);
}

/// Restarts the screencast in another format. Both commands are sent without waiting for their
/// replies: a frame painted in between must not be dropped (it would stay unacknowledged and
/// stall delivery). Chromium processes them in order on the same socket.
fn restart_screencast(cdp: &mut Cdp, session: &str, params: Value) -> anyhow::Result<()> {
    cdp.send(Some(session), "Page.stopScreencast", json!({}))?;
    cdp.send(Some(session), "Page.startScreencast", params)?;
    Ok(())
}

fn ack_screencast_frame(cdp: &mut Cdp, session: &str, ack: &mut Option<i64>) -> anyhow::Result<()> {
    if let Some(id) = ack.take() {
        cdp.send(
            Some(session),
            "Page.screencastFrameAck",
            json!({ "sessionId": id }),
        )?;
    }
    Ok(())
}

/// The one browser all browser sources share (as in OBS, where every browser source is a page in one
/// embedded browser). Each source is a window of it, so the program runs one set of browser helper
/// processes, one GPU process included, instead of a whole copy of Edge per source. It starts with the
/// first source, and ends (with every process it started) when the last one is removed.
struct SharedBrowser {
    child: Mutex<Child>,
    pid: u32,
    ws_url: String,
    profile: PathBuf,
    /// Holds every process of this browser, whoever started it, and ends them all with it.
    job: Job,
    /// One connection for opening and closing pages, one at a time: a PC that is behind is not helped by
    /// a dozen new pages at once.
    control: Mutex<Option<Cdp>>,
    /// The pages that belong to a source. Anything else in the browser is a stray (see [`Self::tidy`]).
    pages: Mutex<HashSet<String>>,
    /// Set when the browser is given up or no longer needed.
    ended: Arc<AtomicBool>,
}

/// How often strays are looked for.
const TIDY_EVERY: Duration = Duration::from_secs(5);

/// A source's page. It is closed when this goes, however that comes about.
struct Page<'a> {
    browser: &'a SharedBrowser,
    id: String,
}

impl Drop for Page<'_> {
    fn drop(&mut self) {
        self.browser.pages.lock().remove(&self.id);
        if self.browser.ended.load(Ordering::Relaxed) {
            return;
        }
        // If this fails the page is a stray from here on, and is closed as one.
        let _ = self
            .browser
            .command("Target.closeTarget", json!({ "targetId": self.id }));
    }
}

impl SharedBrowser {
    fn start() -> anyhow::Result<Self> {
        let exe = find_browser()
            .ok_or_else(|| anyhow::anyhow!("Microsoft Edge or Google Chrome not found"))?;
        let profile = std::env::temp_dir().join(format!(
            "ferrous-browser-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        let mut cmd = Command::new(&exe);
        cmd.args([
            "--headless=new",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--hide-scrollbars",
            "--mute-audio",
            "--autoplay-policy=no-user-gesture-required",
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-backgrounding-occluded-windows",
            // Only what a page needs: no extensions (each a process of its own), nothing that updates,
            // syncs or reports by itself, and pages share a handful of processes.
            "--disable-extensions",
            "--disable-component-extensions-with-background-pages",
            "--disable-component-update",
            "--disable-background-networking",
            "--disable-sync",
            "--disable-default-apps",
            "--disable-breakpad",
            "--metrics-recording-only",
            "--disable-features=Translate,MediaRouter,OptimizationHints",
            "--renderer-process-limit=6",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        #[cfg(not(windows))]
        if unsafe { libc_geteuid() } == 0 {
            cmd.arg("--no-sandbox"); // Chromium refuses to run as root otherwise.
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No window, and not running yet: it is held to its limits before it can start anything.
            cmd.creation_flags(0x0800_0000 | 0x0000_0004);
        }
        sweep_orphans();
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow::anyhow!("couldn't start {}: {e}", exe.display()))?;
        let job = match Job::hold(&child) {
            Ok(job) => job,
            Err(e) => {
                // Never without its limits.
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("couldn't limit the browser's processes, so it was not started: {e}");
            }
        };

        // Ready when the browser writes its DevTools address: to the `DevToolsActivePort` file in its profile
        // (always, and the only way on some Windows setups) or as a "DevTools listening on ws://…" line.
        let stderr = child.stderr.take().expect("piped");
        let (tx, rx) = crossbeam_channel::bounded::<String>(1);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(i) = line.find("ws://") {
                    let _ = tx.send(line[i..].trim().to_string());
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        let ws_url = loop {
            if let Ok(u) = rx.try_recv() {
                break u;
            }
            if let Some(u) = std::fs::read_to_string(profile.join("DevToolsActivePort"))
                .ok()
                .and_then(|t| {
                    let mut l = t.lines();
                    let (port, path) = (l.next()?.trim(), l.next()?.trim());
                    (!port.is_empty() && path.starts_with('/'))
                        .then(|| format!("ws://127.0.0.1:{port}{path}"))
                })
            {
                break u;
            }
            // The process we launched can hand over to a child and exit cleanly (code 0) while the browser
            // carries on, so only a failed exit, or running out of time, is a failure.
            let failed = child.try_wait().ok().flatten().filter(|st| !st.success());
            if failed.is_some() || Instant::now() >= deadline {
                end(&mut child, &job, &profile);
                anyhow::bail!(
                    "browser didn't start{}",
                    failed
                        .map(|s| format!(" (it exited: {s})"))
                        .unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let pid = child.id();
        Ok(Self {
            child: Mutex::new(child),
            pid,
            ws_url,
            profile,
            job,
            control: Mutex::new(None),
            pages: Mutex::default(),
            ended: Arc::default(),
        })
    }

    /// One command on the control connection, which is made again when it broke.
    fn command(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let mut control = self
            .control
            .try_lock_for(ANSWER)
            .ok_or_else(|| anyhow::anyhow!("the browser is busy"))?;
        if control.is_none() {
            *control = Some(Cdp::connect(&self.ws_url)?);
        }
        let cdp = control.as_mut().expect("made above");
        let answer = cdp.call(None, method, params);
        if answer.is_err() {
            // An answer that comes later must not be taken for the next command's.
            *control = None;
        }
        answer
    }

    /// Opens an empty page for a source.
    fn open_page(&self, width: u32, height: u32) -> anyhow::Result<Page<'_>> {
        // Held until the page is on the list, so that it is never taken for a stray.
        let mut pages = self
            .pages
            .try_lock_for(ANSWER)
            .ok_or_else(|| anyhow::anyhow!("the browser is busy"))?;
        let target = self.command(
            "Target.createTarget",
            json!({ "url": "about:blank", "width": width, "height": height, "newWindow": true }),
        )?;
        let id = target["targetId"].as_str().unwrap_or_default().to_string();
        anyhow::ensure!(!id.is_empty(), "the browser opened no page");
        pages.insert(id.clone());
        Ok(Page { browser: self, id })
    }

    /// Closes every page that belongs to no source: one that was asked for but came too late, and
    /// windows that a page opened by itself. `home` is the browser's own first page, without which it
    /// would close.
    fn tidy(&self, home: &str) -> anyhow::Result<usize> {
        let Some(pages) = self.pages.try_lock() else {
            return Ok(0); // one is being opened; there is a next time
        };
        let all = self.command("Target.getTargets", json!({}))?;
        let strays: Vec<String> = all["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["type"] == "page")
            .filter_map(|t| t["targetId"].as_str())
            .filter(|id| *id != home && !pages.contains(*id))
            .map(str::to_string)
            .collect();
        for id in &strays {
            self.command("Target.closeTarget", json!({ "targetId": id }))?;
        }
        Ok(strays.len())
    }

    /// Keeps the browser tidy for as long as it is in use.
    fn keep_tidy(this: &Arc<Self>) -> anyhow::Result<()> {
        let (weak, ended) = (Arc::downgrade(this), this.ended.clone());
        // It opens its first page as it starts, which can take a moment.
        let mut home = None;
        for _ in 0..40 {
            let all = this.command("Target.getTargets", json!({}))?;
            home = all["targetInfos"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| t["type"] == "page")
                .and_then(|t| Some(t["targetId"].as_str()?.to_string()));
            if home.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let home = home.ok_or_else(|| anyhow::anyhow!("the browser opened no page"))?;
        std::thread::Builder::new()
            .name("browser-tidy".into())
            .spawn(move || {
                let mut last = Instant::now();
                while !ended.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(250));
                    if last.elapsed() < TIDY_EVERY {
                        continue;
                    }
                    last = Instant::now();
                    let Some(browser) = weak.upgrade() else { break };
                    match browser.tidy(&home) {
                        Ok(0) => {}
                        Ok(n) => log::info!("browser sources: closed {n} page(s) nobody was using"),
                        Err(e) => log::debug!("browser sources: {e}"),
                    }
                }
            })?;
        Ok(())
    }

    /// Ends the browser with everything it started. Its sources notice and are started again.
    fn end(&self) {
        if !self.ended.swap(true, Ordering::Relaxed) {
            log::debug!("browser sources: ending browser {}", self.pid);
            end(&mut self.child.lock(), &self.job, &self.profile);
        }
    }

    /// Whether the browser still answers (its launcher process may have exited while it carries on).
    fn running(&self) -> bool {
        if self.ended.load(Ordering::Relaxed) {
            return false;
        }
        let Some(addr) = address(&self.ws_url) else {
            return false;
        };
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
    }

    /// The browser every source uses: the running one, or a new one when there is none (or it died).
    fn acquire() -> anyhow::Result<Arc<SharedBrowser>> {
        static CURRENT: Mutex<std::sync::Weak<SharedBrowser>> = Mutex::new(std::sync::Weak::new());
        // When starting fails, every source asking in the next while gets the same answer at once. Each
        // attempt launches a whole browser, so retrying every few seconds for every source piled up
        // processes and disk until the PC stalled.
        static FAILED: Mutex<Option<(Instant, String)>> = Mutex::new(None);
        const RETRY_AFTER: Duration = Duration::from_secs(30);
        let mut cur = CURRENT.lock();
        if let Some(b) = cur.upgrade() {
            if b.running() {
                return Ok(b);
            }
            // Sources may still hold on to it. There are never two.
            b.end();
        }
        if let Some((at, why)) = FAILED
            .lock()
            .as_ref()
            .filter(|(at, _)| at.elapsed() < RETRY_AFTER)
        {
            let _ = at;
            anyhow::bail!("{why} (will try again shortly)");
        }
        let started = Self::start().map(Arc::new).and_then(|b| {
            Self::keep_tidy(&b)?;
            Ok(b)
        });
        match started {
            Ok(b) => {
                *FAILED.lock() = None;
                *cur = Arc::downgrade(&b);
                Ok(b)
            }
            Err(e) => {
                *FAILED.lock() = Some((Instant::now(), e.to_string()));
                Err(e)
            }
        }
    }
}

impl Drop for SharedBrowser {
    fn drop(&mut self) {
        self.end();
    }
}

/// Where a browser listens.
fn address(ws_url: &str) -> Option<std::net::SocketAddr> {
    ws_url
        .strip_prefix("ws://")?
        .split('/')
        .next()?
        .parse()
        .ok()
}

/// Ends a browser's processes and deletes its folder.
fn end(child: &mut Child, job: &Job, profile: &std::path::Path) {
    job.end();
    let _ = child.kill();
    let _ = child.wait();
    #[cfg(not(windows))]
    kill_profile(profile);
    if std::fs::remove_dir_all(profile).is_ok() {
        return;
    }
    // Windows lets go of the files a moment after the processes are gone.
    let profile = profile.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("browser-folder".into())
        .spawn(move || {
            for _ in 0..50 {
                if std::fs::remove_dir_all(&profile).is_ok() || !profile.exists() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            log::warn!(
                "browser sources: {} could not be deleted",
                profile.display()
            );
        });
}

/// Pages that keep failing are tried less and less often: every attempt costs a page, and a page that
/// brought the browser down once will do it again.
mod patience {
    use super::*;

    /// A page that ran this long was all right.
    const WELL: Duration = Duration::from_secs(60);
    const LONGEST: Duration = Duration::from_secs(60);

    static FAILED: Mutex<Vec<(String, u32, Instant)>> = Mutex::new(Vec::new());

    /// How long to leave a page alone after it failed `times` times in a row.
    pub(super) fn wait_after(times: u32) -> Duration {
        Duration::from_secs(1 << times.min(6)).min(LONGEST)
    }

    /// How much longer to leave `url` alone.
    pub(super) fn wait(url: &str) -> Option<Duration> {
        FAILED
            .lock()
            .iter()
            .find(|f| f.0 == url)
            .and_then(|f| f.2.checked_duration_since(Instant::now()))
            .filter(|d| !d.is_zero())
    }

    /// A page ended by itself after `ran`.
    pub(super) fn failed(url: &str, ran: Duration) {
        let mut all = FAILED.lock();
        let at = all.iter().position(|f| f.0 == url);
        let times = match at.map(|i| all.swap_remove(i)) {
            Some(f) if ran < WELL => f.1 + 1,
            _ => 1,
        };
        // Pages nobody has tried for a while need no memory.
        all.retain(|f| f.2 + LONGEST * 2 > Instant::now());
        all.push((url.to_string(), times, Instant::now() + wait_after(times)));
    }
}

/// What a source shows. It can change while the page runs.
#[derive(Clone, Debug, PartialEq)]
struct Wanted {
    url: String,
    width: u32,
    height: u32,
    fps: u32,
    css: String,
}

impl Wanted {
    fn new(url: &str, width: u32, height: u32, fps: u32, css: &str) -> Self {
        Self {
            url: url.to_string(),
            width: width.clamp(16, 3840),
            height: height.clamp(16, 2160),
            fps,
            css: css.to_string(),
        }
    }
}

/// How long a changed setting has to rest before the page follows: an address is typed letter by letter.
const SETTLE: Duration = Duration::from_millis(600);

/// A web page rendered as a source.
pub struct BrowserSource {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    /// Advances only when a decoded screencast/snapshot picture is published. Chromium sends a
    /// frame only when the page repaints, and identical payloads are dropped before decode, so a
    /// still page leaves this unchanged and can static-skip.
    serial: Arc<AtomicU64>,
    /// When the engine last asked for a frame. A source nobody samples stops decoding (see `run`).
    last_poll: Arc<Mutex<Instant>>,
    alive: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    /// Keeps the shared browser running while this source exists. `None` on the GPU path, where the
    /// page lives in the WebView2 host instead (see [`Self::gpu`]).
    browser: Option<Arc<SharedBrowser>>,
    /// What to show, and since when.
    wanted: Arc<Mutex<(Wanted, Instant)>>,
    capture: CaptureSize,
    /// Whether the engine decides how many pixels are captured.
    auto: bool,
    /// The canvas rate, above which pictures are wasted; 0 = unknown.
    canvas_fps: u32,
    /// The GPU handoff host when it took over (see [`crate::webview_host`]); `None` on the CDP path.
    /// Its frames are the source's frames, so it is dropped with the source.
    #[cfg(windows)]
    gpu: Option<crate::webview_host::WebViewHost>,
    /// The WebView host fixes its page and capture size at start; a settled edit recreates it.
    #[cfg(windows)]
    gpu_initial: Option<(Wanted, (u32, u32))>,
    /// Whether the source asked for the GPU handoff, as it was started. A change to it restarts the
    /// source (the host is built at start), so [`Self::update`] reports the difference.
    #[cfg(windows)]
    gpu_path: bool,
    thread: Option<JoinHandle<()>>,
}

/// How many pixels a running browser source captures, changeable while it runs.
///
/// Only the captured picture changes size: the page's viewport (and so its layout) stays put, the
/// screencast is restarted with the new `maxWidth`/`maxHeight`, and no navigation happens, so the
/// page's state survives a resize.
#[derive(Clone)]
pub struct CaptureSize(Arc<Mutex<((u32, u32), Instant)>>);

fn even_clamp(w: u32, h: u32) -> (u32, u32) {
    let (max_w, max_h) = ferrous_core::scene::BROWSER_CAPTURE_MAX;
    let up = |v: u32, max: u32| ((v.clamp(16, max)).saturating_add(1) & !1).min(max & !1);
    (up(w, max_w), up(h, max_h))
}

impl CaptureSize {
    fn new(width: u32, height: u32) -> Self {
        Self(Arc::new(Mutex::new((
            even_clamp(width, height),
            Instant::now(),
        ))))
    }

    /// Sets the size of the next captured frames. The page keeps its layout size.
    pub fn set(&self, width: u32, height: u32) {
        let size = even_clamp(width, height);
        let mut state = self.0.lock();
        if state.0 != size {
            *state = (size, Instant::now());
        }
    }

    /// Current (even-clamped) size.
    pub fn get(&self) -> (u32, u32) {
        self.0.lock().0
    }

    #[cfg(windows)]
    fn settled_change_from(&self, initial: (u32, u32)) -> bool {
        let state = self.0.lock();
        state.0 != initial && state.1.elapsed() >= SETTLE
    }
}

/// Frames Chromium sends per picture kept, so its paint rate obeys the source's fps cap
/// (it paints at about 60 Hz).
fn every_nth_frame(fps: u32) -> u32 {
    if fps == 0 || fps >= 60 {
        1
    } else {
        (60 / fps).max(1)
    }
}

/// The escape hatch for the GPU handoff: `FERROUS_BROWSER_GPU=0` (or `off`, `false`, `no`) forces
/// the browser path even when the source asks for the handoff, mirroring the `FERROUS_CAPTURE_STATS`
/// style. Unset or any other value leaves the source's own setting alone.
#[cfg(windows)]
fn gpu_env_forces_cdp() -> bool {
    match std::env::var("FERROUS_BROWSER_GPU") {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "0" | "off" | "false" | "no"
        ),
        Err(_) => false,
    }
}

impl BrowserSource {
    /// Starts rendering `url` at the given size and frame rate.
    pub fn start(
        url: &str,
        width: u32,
        height: u32,
        fps: u32,
        css: &str,
        gpu_path: bool,
    ) -> anyhow::Result<Self> {
        Self::start_sized(
            Wanted::new(url, width, height, fps, css),
            (width, height),
            false,
            gpu_path,
        )
        .map(|(s, _)| s)
    }

    /// A source whose page lays out at `viewport` but only captures `capture` pixels. Used by the
    /// auto-size option: the page looks the same, the decoded frames just cost less.
    pub fn start_auto(
        url: &str,
        viewport: (u32, u32),
        capture: (u32, u32),
        fps: u32,
        css: &str,
        gpu_path: bool,
    ) -> anyhow::Result<(Self, CaptureSize)> {
        let wanted = Wanted::new(url, viewport.0, viewport.1, fps, css);
        Self::start_sized(wanted, capture, true, gpu_path)
    }

    /// Tells the source the canvas rate, for settings that change while it runs.
    pub fn on_canvas(mut self, fps: u32) -> Self {
        self.canvas_fps = fps;
        self
    }

    fn start_sized(
        wanted: Wanted,
        capture: (u32, u32),
        auto: bool,
        gpu_path: bool,
    ) -> anyhow::Result<(Self, CaptureSize)> {
        if patience::wait(&wanted.url).is_some() {
            // The same words every time: a new text would be a new message to the user.
            anyhow::bail!("The page stopped working. It is tried again, less and less often.");
        }
        let capture = CaptureSize::new(capture.0, capture.1);
        #[cfg(windows)]
        let gpu_initial = (wanted.clone(), capture.get());
        let wanted = Arc::new(Mutex::new((wanted, Instant::now())));
        let latest: Arc<Mutex<Option<VideoFrame>>> = Arc::default();
        let serial = Arc::new(AtomicU64::new(0));
        let last_poll = Arc::new(Mutex::new(Instant::now()));
        let alive = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));

        // The GPU handoff, when asked for: the page renders in the WebView2 host and the picture
        // is handed over as a GPU texture. A session that can't host a webview (service, SYSTEM,
        // session 0) or a missing runtime fails here, and the CDP path takes over unchanged.
        // `FERROUS_BROWSER_GPU=0` is the escape hatch that forces the CDP path even when the
        // source asks for the handoff (see [`gpu_env_forces_cdp`]).
        #[cfg(windows)]
        let gpu = if gpu_path && !gpu_env_forces_cdp() {
            let (w, h) = capture.get();
            let page = wanted.lock().0.clone();
            match crate::webview_host::WebViewHost::start(&page.url, w, h, page.fps, &page.css) {
                Ok(host) => {
                    log::info!("browser source: the GPU handoff host took over");
                    Some(host)
                }
                Err(e) => {
                    log::warn!("browser source: the GPU handoff host failed ({e:#}); using the browser path");
                    None
                }
            }
        } else {
            None
        };

        // The host, its field and every use of it are `#[cfg(windows)]`; this one was not, so the
        // crate stopped compiling anywhere else. CI builds Windows only and never saw it. Nothing
        // changes on Windows: off it, there is no host, so the browser path is always taken.
        #[cfg(windows)]
        let handed_off = gpu.is_some();
        #[cfg(not(windows))]
        let handed_off = {
            let _ = gpu_path;
            false
        };
        let browser = if handed_off {
            None
        } else {
            Some(SharedBrowser::acquire()?)
        };
        let (l2, p2, a2, s2, n2, c2) = (
            latest.clone(),
            last_poll.clone(),
            alive.clone(),
            stop.clone(),
            serial.clone(),
            capture.clone(),
        );
        let thread = browser
            .as_ref()
            .map(|b| {
                let (b2, w2) = (b.clone(), wanted.clone());
                std::thread::Builder::new()
                    .name("browser-source".into())
                    .spawn(move || {
                        let started = Instant::now();
                        if let Err(e) = run(&b2, &w2, &c2, &l2, &p2, &s2, &n2) {
                            log::warn!("browser source: {e}");
                            if !s2.load(Ordering::Relaxed) {
                                patience::failed(&w2.lock().0.url, started.elapsed());
                            }
                            #[cfg(test)]
                            eprintln!("browser source error: {e}");
                        }
                        a2.store(false, Ordering::Relaxed);
                    })
            })
            .transpose()?;
        Ok((
            Self {
                latest,
                serial,
                last_poll,
                alive,
                stop,
                browser,
                wanted,
                capture: capture.clone(),
                auto,
                canvas_fps: 0,
                #[cfg(windows)]
                gpu_initial: gpu.as_ref().map(|_| gpu_initial),
                #[cfg(windows)]
                gpu,
                #[cfg(windows)]
                gpu_path,
                thread,
            },
            capture,
        ))
    }
}

#[cfg(not(windows))]
extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}

/// Everything a browser starts, held together by Windows: ended all at once when the browser is, or when
/// Ferrous goes, however it goes (closed, crashed, killed from Task Manager). And however wrong things
/// go inside, it cannot take the PC with it: there is a most that all of it together may use.
#[cfg(windows)]
struct Job(windows::Win32::Foundation::HANDLE);

// SAFETY: a job handle may be used from any thread.
#[cfg(windows)]
unsafe impl Send for Job {}
#[cfg(windows)]
unsafe impl Sync for Job {}

/// The most processes one browser may have. Pages share six; the rest is the browser's own and frames
/// from other sites.
#[cfg(windows)]
const MOST_PROCESSES: u32 = 48;

/// The most memory one browser may use with all its processes: half of what the PC has, within reason.
#[cfg_attr(not(windows), allow(dead_code))]
fn most_memory(total: u64) -> u64 {
    const GB: u64 = 1 << 30;
    (total / 2).clamp(2 * GB, 8 * GB)
}

#[cfg(windows)]
#[link(name = "ntdll", kind = "raw-dylib")]
extern "system" {
    fn NtResumeProcess(process: windows::Win32::Foundation::HANDLE) -> i32;
}

#[cfg(windows)]
impl Job {
    /// Puts a process that has not run yet in a job of its own, and lets it go.
    fn hold(child: &Child) -> anyhow::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_JOB_MEMORY,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        let total = sysinfo::System::new().map_or(0, |mut s| {
            s.refresh_memory();
            s.total_memory()
        });
        let process = HANDLE(child.as_raw_handle());
        // SAFETY: plain calls on handles that are live here; the limits outlive their call.
        unsafe {
            let job = Self(CreateJobObjectW(None, windows::core::PCWSTR::null())?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_JOB_MEMORY;
            info.BasicLimitInformation.ActiveProcessLimit = MOST_PROCESSES;
            info.JobMemoryLimit = most_memory(total) as usize;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
            AssignProcessToJobObject(job.0, process)?;
            let status = NtResumeProcess(process);
            anyhow::ensure!(status >= 0, "it could not be let go ({status:#x})");
            Ok(job)
        }
    }

    fn end(&self) {
        // SAFETY: the handle is live; ending an empty job does nothing.
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(self.0, 1) };
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: closed only here. Closing the last handle ends whatever is still inside.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(not(windows))]
struct Job;

#[cfg(not(windows))]
impl Job {
    fn hold(_: &Child) -> anyhow::Result<Self> {
        Ok(Self)
    }

    fn end(&self) {}
}

/// Browsers left running by an earlier Ferrous that didn't get to clean up (an older version, or a crash
/// before the job existed): each one's profile folder is named `ferrous-browser-<owner pid>-…`. Ends the
/// ones whose owner is no longer running and deletes their leftover folders. Runs once per launch.
fn sweep_orphans() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
        let Ok(mut sys) = System::new() else { return };
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        );
        let me = std::process::id();
        let owner_of = |name: &str| -> Option<u32> {
            name.split("ferrous-browser-")
                .nth(1)?
                .split('-')
                .next()?
                .parse()
                .ok()
        };
        let mut ended = 0;
        for p in sys.processes().values() {
            let Some(owner) = p.cmd().iter().find_map(|a| {
                a.to_str()
                    .filter(|s| s.starts_with("--user-data-dir="))
                    .and_then(owner_of)
            }) else {
                continue;
            };
            if owner != me && sys.process(sysinfo::Pid::from_u32(owner)).is_none() {
                p.kill();
                ended += 1;
            }
        }
        if let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) {
            for e in dir.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if let Some(owner) = name
                    .starts_with("ferrous-browser-")
                    .then(|| owner_of(&name))
                    .flatten()
                {
                    if owner != me && sys.process(sysinfo::Pid::from_u32(owner)).is_none() {
                        let _ = std::fs::remove_dir_all(e.path());
                    }
                }
            }
        }
        if ended > 0 {
            log::info!(
                "browser source: ended {ended} browser process(es) left over from an earlier run"
            );
        }
    });
}

/// Ends every process started with this profile folder (the browser may have handed over to a child that
/// is no longer under the launched process). Windows' job does this without looking.
#[cfg(not(windows))]
fn kill_profile(profile: &std::path::Path) {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let Ok(mut sys) = System::new() else { return };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    let want = format!("--user-data-dir={}", profile.display());
    for p in sys.processes().values() {
        if p.cmd().iter().any(|a| a.to_str() == Some(want.as_str())) {
            p.kill();
        }
    }
}

fn rand_suffix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// Makes the page look the way `wanted` says, but for its address. Returns the id of the script that adds
/// the custom CSS, if there is one, to be handed in again with the next change.
fn dress(
    cdp: &mut Cdp,
    s: Option<&str>,
    wanted: &Wanted,
    script: Option<String>,
) -> anyhow::Result<Option<String>> {
    cdp.call(
        s,
        "Emulation.setDeviceMetricsOverride",
        json!({ "width": wanted.width, "height": wanted.height, "deviceScaleFactor": 1, "mobile": false }),
    )?;
    if let Some(id) = script {
        cdp.call(
            s,
            "Page.removeScriptToEvaluateOnNewDocument",
            json!({ "identifier": id }),
        )?;
    }
    if wanted.css.trim().is_empty() {
        return Ok(None);
    }
    let js = format!(
        "(()=>{{const add=()=>{{const s=document.createElement('style');s.textContent={};(document.head||document.documentElement).appendChild(s)}};if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',add);else add();}})()",
        serde_json::to_string(&wanted.css)?
    );
    let added = cdp.call(
        s,
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": js }),
    )?;
    Ok(added["identifier"].as_str().map(str::to_string))
}

fn run(
    browser: &SharedBrowser,
    wanted: &Mutex<(Wanted, Instant)>,
    capture: &CaptureSize,
    latest: &Mutex<Option<VideoFrame>>,
    last_poll: &Mutex<Instant>,
    stop: &AtomicBool,
    serial: &AtomicU64,
) -> anyhow::Result<()> {
    let mut now = wanted.lock().0.clone();
    // Closed at the end of this function, whichever way that is reached.
    let page = browser.open_page(now.width, now.height)?;
    let mut cdp = Cdp::connect(&browser.ws_url)?;
    let attached = cdp.call(
        None,
        "Target.attachToTarget",
        json!({ "targetId": page.id, "flatten": true }),
    )?;
    let session = attached["sessionId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let s = Some(session.as_str());
    cdp.call(s, "Page.enable", json!({}))?;
    // Says when the page crashes, which nothing else would.
    cdp.call(s, "Inspector.enable", json!({}))?;
    // With several windows open only the newest counts as visible and focused; the others stop painting.
    // These make every source's page behave as the one in front.
    cdp.call(
        s,
        "Emulation.setFocusEmulationEnabled",
        json!({ "enabled": true }),
    )?;
    // Transparent page background, like OBS's browser source.
    cdp.call(
        s,
        "Emulation.setDefaultBackgroundColorOverride",
        json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }),
    )?;
    let mut script = dress(&mut cdp, s, &now, None)?;
    let mut every_nth = every_nth_frame(now.fps);
    // PNG while the page may be see-through. WebP carries the same pixels in fewer bytes, but the
    // bytes only cross a local socket; what counts is the work per picture, and Chromium's lossless
    // WebP encoder takes several times longer than its PNG one (measured on an animated,
    // transparent 1080p overlay: about 10 pictures a second against about 47, with a quarter of the
    // CPU per picture on this side too). `FERROUS_BROWSER_WEBP` brings WebP back for a comparison.
    // JPEG has no alpha, so it is only requested once a page has proved fully opaque (see the frame
    // handler): that keeps transparent overlays compositing exactly as before while making an
    // opaque page (a dashboard, a video page) cheaper per frame.
    let webp = std::env::var_os("FERROUS_BROWSER_WEBP").is_some();
    let png_only = std::env::var_os("FERROUS_BROWSER_PNG").is_some();
    let force_lossless = png_only || std::env::var_os("FERROUS_BROWSER_LOSSLESS").is_some();
    let lossless_format: &'static str = if webp && !png_only {
        LOSSLESS_WEBP
    } else {
        LOSSLESS_PNG
    };
    let forced_jpeg = std::env::var_os("FERROUS_BROWSER_JPEG").is_some();
    let mut format: &'static str = if forced_jpeg {
        // Explicit opt-in (testing/comparison): JPEG from the first frame, alpha sacrificed.
        JPEG
    } else {
        lossless_format
    };
    let mut jpeg_allowed = !force_lossless;
    let mut capture_now = capture.get();
    // Never ask for more pixels than the page has (Chromium wouldn't upscale them anyway).
    capture_now = (capture_now.0.min(now.width), capture_now.1.min(now.height));
    cdp.call(
        s,
        "Page.startScreencast",
        screencast_params(format, capture_now.0, capture_now.1, every_nth),
    )?;
    let mut bad_frames = 0;
    // Navigate last: the screencast must already be running on the page.
    cdp.send(s, "Page.navigate", json!({ "url": now.url }))?;

    let stats_on = std::env::var("FERROUS_CAPTURE_STATS").is_ok_and(|v| v == "1");
    let mut stats = BrowserStats::new(stats_on);
    // Reused across frames: the base64 payload, the RGB/luma decode scratch, and the BGRA frame
    // buffers (the latter come back from `FramePool` once every consumer has dropped them).
    let mut payload = Vec::new();
    let mut rgb = Vec::new();
    let mut png = PngReader::default();
    let mut pool = FramePool::default();
    let mut repeats = RepeatFilter::default();
    let mut geometry: Option<FrameGeometry> = None;
    let mut hint = (now.width, now.height);
    let mut opaque_frames = 0u32;

    // The screencast only sends a frame when the page repaints, so a page that sits still (or a window
    // that missed its paint) can leave the source empty. After a quiet spell, one snapshot of the page
    // fills the gap; a page that is animating never needs it.
    const QUIET: Duration = Duration::from_secs(3);
    // A source nobody samples (hidden scene, an item that isn't drawn) needn't decode anything: after
    // this long without a poll, frames are acknowledged and dropped undecoded, and the page's screencast
    // is stopped until a frame is asked for again.
    const IDLE: Duration = Duration::from_secs(1);
    // A hidden source can retain several full-size decode buffers indefinitely. Keep them for
    // brief scene switches, then return the scratch while preserving the last published picture.
    const IDLE_RELEASE: Duration = Duration::from_secs(30);
    let mut idle_since: Option<Instant> = None;
    let mut idle_released = false;
    let mut last_frame = Instant::now();
    let mut still = Still::default();
    // A page that owes a picture this long is stuck (a script that never ends).
    const STUCK: Duration = Duration::from_secs(30);
    let mut screencasting = true;
    // The page's own viewport, used to take a still of it at the capture size below. A full-size
    // still keeps the old request exactly (a clip could composite a transparent page differently).
    let shot = |capture: (u32, u32), (width, height): (u32, u32)| {
        if capture == (width, height) {
            return json!({ "format": "png", "fromSurface": true });
        }
        let scale = (capture.0 as f64 / width as f64).min(capture.1 as f64 / height as f64);
        json!({
            "format": "png",
            "fromSurface": true,
            "clip": {
                "x": 0.0,
                "y": 0.0,
                "width": width as f64,
                "height": height as f64,
                "scale": scale
            }
        })
    };
    while !stop.load(Ordering::Relaxed) {
        let idle = last_poll.lock().elapsed() >= IDLE;
        if idle {
            let since = idle_since.get_or_insert_with(Instant::now);
            if !idle_released && since.elapsed() >= IDLE_RELEASE {
                pool.clear();
                payload = Vec::new();
                rgb = Vec::new();
                png = PngReader::default();
                repeats = RepeatFilter::default();
                idle_released = true;
            }
        } else {
            idle_since = None;
            idle_released = false;
        }
        // A setting changed, and has rested since: the page follows without being opened again.
        let next = {
            let w = wanted.lock();
            (w.0 != now && w.1.elapsed() >= SETTLE).then(|| w.0.clone())
        };
        if let Some(next) = next {
            // No new pictures while the page changes: they would show it half changed.
            cdp.send(s, "Page.stopScreencast", json!({}))?;
            script = dress(&mut cdp, s, &next, script)?;
            // Pictures of the page as it was; the screencast they belong to has been stopped.
            cdp.early.retain(|v| v["method"] != "Page.screencastFrame");
            every_nth = every_nth_frame(next.fps);
            let load = next.url != now.url || next.css != now.css;
            now = next;
            format = if forced_jpeg { JPEG } else { lossless_format };
            opaque_frames = 0;
            repeats.reset();
            still = Still::default();
            capture_now = capture.get();
            capture_now = (capture_now.0.min(now.width), capture_now.1.min(now.height));
            screencasting = false;
            if load {
                cdp.send(s, "Page.navigate", json!({ "url": now.url }))?;
            }
        }
        // The item was resized: change how many pixels are captured, never the page's layout or
        // state. Stopping and starting the screencast keeps the page loaded (no navigation).
        let want = capture.get();
        let want = (want.0.min(now.width), want.1.min(now.height));
        if want != capture_now {
            capture_now = want;
            if !idle && screencasting {
                restart_screencast(
                    &mut cdp,
                    &session,
                    screencast_params(format, capture_now.0, capture_now.1, every_nth),
                )?;
            }
        }
        if idle {
            if screencasting {
                screencasting = false;
                let _ = cdp.send(s, "Page.stopScreencast", json!({}));
            }
        } else if !screencasting {
            // Sampled again: restart the screencast and take one picture straight away, since a page
            // that sits still won't repaint for it. The last decoded frame stays available meanwhile.
            screencasting = true;
            // Sent rather than called: waiting for the reply here would drop (and leave unacknowledged)
            // any frame the page painted in the meantime.
            cdp.send(
                s,
                "Page.startScreencast",
                screencast_params(format, capture_now.0, capture_now.1, every_nth),
            )?;
            last_frame = Instant::now();
            if !still.open() {
                still.asked(cdp.send(
                    s,
                    "Page.captureScreenshot",
                    shot(capture_now, (now.width, now.height)),
                )?);
            }
        }
        let msg = cdp.read()?;
        if !idle && still.owed() >= STUCK {
            anyhow::bail!("the page stopped answering");
        }
        if !idle && (still.lost() || (!still.open() && last_frame.elapsed() >= QUIET)) {
            last_frame = Instant::now();
            still.asked(cdp.send(
                s,
                "Page.captureScreenshot",
                shot(capture_now, (now.width, now.height)),
            )?);
        }
        let Some(mut v) = msg else {
            continue;
        };
        if matches!(
            v["method"].as_str(),
            Some("Inspector.targetCrashed" | "Target.detachedFromTarget")
        ) {
            anyhow::bail!("the page crashed");
        }
        if v["method"] == "Page.frameNavigated" && v["params"]["frame"]["parentId"].is_null() {
            still.navigated();
        }
        // A page can become transparent on navigation. Switching back to lossless before the new
        // page paints keeps its alpha correct; without this, an opaque -> transparent navigation
        // would composite the page on black.
        if v["method"] == "Page.frameNavigated"
            && v["params"]["frame"]["parentId"].is_null()
            && format == JPEG
            && !forced_jpeg
        {
            format = lossless_format;
            opaque_frames = 0;
            bad_frames = 0;
            repeats.reset();
            log::debug!("browser source: navigation; requesting lossless frames again");
            restart_screencast(
                &mut cdp,
                &session,
                screencast_params(format, capture_now.0, capture_now.1, every_nth),
            )?;
        }
        if still.answered(&v) {
            if stats.on {
                stats.snapshots += 1;
            }
            if let Some(b64) = v["result"]["data"].as_str() {
                if let Some(n) = decode_base64(b64, &mut payload) {
                    // Snapshots are PNG, so they can still prove transparency while the screencast
                    // is on JPEG: a quiet page that turned transparent without navigating (a
                    // client-side route, an overlay) is moved back to lossless instead of keeping
                    // its background black.
                    let classify = jpeg_allowed;
                    if let Some(decoded) = decode_frame(
                        &payload[..n],
                        &mut pool,
                        &mut rgb,
                        &mut png,
                        classify,
                        stats.on,
                    ) {
                        let transparent = classify && !decoded.opaque;
                        stats.add(&decoded);
                        publish(latest, serial, decoded.frame);
                        if transparent && format == JPEG && !forced_jpeg {
                            format = lossless_format;
                            opaque_frames = 0;
                            repeats.reset();
                            log::info!(
                                "browser source: page has transparency; requesting lossless frames again"
                            );
                            restart_screencast(
                                &mut cdp,
                                &session,
                                screencast_params(format, capture_now.0, capture_now.1, every_nth),
                            )?;
                        }
                    }
                }
            }
        }
        if v["method"] == "Page.screencastFrame" {
            let p = &v["params"];
            // Chromium sends the next screencast picture after the acknowledgement. Finish this
            // picture first so slow decodes cannot build a queue of already stale screenshots.
            let mut ack = p["sessionId"].as_i64();
            // Nobody is sampling this source: the frame is dropped without the base64 and image decode.
            if idle {
                ack_screencast_frame(&mut cdp, &session, &mut ack)?;
                continue;
            }
            last_frame = Instant::now();
            if let Some(m) = FrameGeometry::from_metadata(&p["metadata"]) {
                hint = m.pixel_size(capture_now.0, capture_now.1);
                if geometry != Some(m) {
                    log::debug!(
                        "browser source: viewport {}x{} (scale {}, offset top {}, scroll {},{}), \
                         frame hint {}x{}",
                        m.device_width,
                        m.device_height,
                        m.page_scale,
                        m.offset_top,
                        m.scroll_x,
                        m.scroll_y,
                        hint.0,
                        hint.1
                    );
                    geometry = Some(m);
                }
            }
            // JSON parsing already owns this large string. Keep that allocation as the repeat
            // filter's previous payload instead of copying the base64 screenshot a second time.
            let Value::String(b64) = v["params"]["data"].take() else {
                ack_screencast_frame(&mut cdp, &session, &mut ack)?;
                continue;
            };
            if stats.on {
                stats.frames += 1;
                stats.bytes += b64.len() as u64;
            }
            // The page re-encoded to exactly the same bytes: the last frame is still current, so
            // there is nothing to decode, convert or hand to the compositor.
            if repeats.is_repeat_owned(b64) {
                if stats.on {
                    stats.repeats += 1;
                }
                stats.log(hint, format);
                ack_screencast_frame(&mut cdp, &session, &mut ack)?;
                continue;
            }
            reserve_scratch(&mut rgb, hint);
            let Some(n) = decode_base64(&repeats.last, &mut payload) else {
                ack_screencast_frame(&mut cdp, &session, &mut ack)?;
                continue;
            };
            match decode_frame(
                &payload[..n],
                &mut pool,
                &mut rgb,
                &mut png,
                jpeg_allowed && format != JPEG,
                stats.on,
            ) {
                Some(decoded) => {
                    bad_frames = 0;
                    stats.add(&decoded);
                    // Every pixel is opaque, so JPEG's missing alpha cannot change the picture.
                    // Requiring a run of frames keeps an opaque splash screen (or a page that is
                    // still compositing) from switching a page that is really transparent.
                    if jpeg_allowed && format != JPEG && decoded.opaque {
                        opaque_frames += 1;
                        if opaque_frames >= OPAQUE_FRAMES_BEFORE_JPEG {
                            format = JPEG;
                            opaque_frames = 0;
                            repeats.reset();
                            log::info!(
                                "browser source: page is fully opaque; requesting JPEG frames"
                            );
                            ack_screencast_frame(&mut cdp, &session, &mut ack)?;
                            restart_screencast(
                                &mut cdp,
                                &session,
                                screencast_params(format, capture_now.0, capture_now.1, every_nth),
                            )?;
                        }
                    } else if format != JPEG {
                        opaque_frames = 0;
                    }
                    publish(latest, serial, decoded.frame);
                }
                None => {
                    bad_frames += 1;
                    if stats.on {
                        stats.failed += 1;
                    }
                    if bad_frames >= 3 {
                        // JPEG failed (or WebP can't be read here): fall back to a lossless
                        // format, and stop trying JPEG for this source.
                        let next = if format == JPEG {
                            jpeg_allowed = false;
                            lossless_format
                        } else if format == LOSSLESS_WEBP {
                            LOSSLESS_PNG
                        } else {
                            format
                        };
                        if next != format {
                            log::warn!(
                                "browser source: {format} frames can't be read here, switching this source to {next}"
                            );
                            format = next;
                            opaque_frames = 0;
                            repeats.reset();
                            ack_screencast_frame(&mut cdp, &session, &mut ack)?;
                            restart_screencast(
                                &mut cdp,
                                &session,
                                screencast_params(format, capture_now.0, capture_now.1, every_nth),
                            )?;
                        }
                        bad_frames = 0;
                    }
                }
            }
            stats.log(hint, format);
            ack_screencast_frame(&mut cdp, &session, &mut ack)?;
        }
    }
    // Close this source's window; the browser itself stays for the other sources.
    Ok(())
}

impl Source for BrowserSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        *self.last_poll.lock() = Instant::now();
        self.latest.lock().clone()
    }

    /// The GPU handoff host's newest picture, or `None` on the CDP path (the engine then takes the
    /// CPU frame from [`Self::latest_frame`], as it did before this override existed).
    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        *self.last_poll.lock() = Instant::now();
        #[cfg(windows)]
        if let Some(host) = &self.gpu {
            return host.latest_gpu_frame();
        }
        None
    }

    /// Decoded pictures only: Chromium sends a frame when the page repaints, and identical encoded
    /// payloads are dropped before decode, so a still page leaves this unchanged. On the GPU path the
    /// host's serial counts published pictures instead (the host copies every frame the page paints).
    fn frame_serial(&self) -> Option<u64> {
        #[cfg(windows)]
        if let Some(host) = &self.gpu {
            return Some(host.frame_serial());
        }
        Some(self.serial.load(Ordering::Relaxed))
    }

    fn poll(&mut self) {
        *self.last_poll.lock() = Instant::now();
    }

    fn is_alive(&self) -> bool {
        #[cfg(windows)]
        if let Some(host) = &self.gpu {
            if !host.is_alive() {
                return false;
            }
            if let Some((initial, capture)) = &self.gpu_initial {
                let wanted = self.wanted.lock();
                if wanted.0 != *initial && wanted.1.elapsed() >= SETTLE {
                    return false;
                }
                if self.auto && self.capture.settled_change_from(*capture) {
                    return false;
                }
            }
            return true;
        }
        self.alive.load(Ordering::Relaxed)
    }

    /// The page follows a changed setting by itself (see `SETTLE`).
    fn update(&mut self, config: &ferrous_core::SourceConfig) -> bool {
        let ferrous_core::SourceConfig::Browser {
            url,
            width,
            height,
            fps,
            css,
            auto_size,
            gpu_path,
            ..
        } = config
        else {
            return false;
        };
        if *auto_size != self.auto || !self.is_alive() {
            return false;
        }
        // The GPU handoff host is built at start, so a change to the setting restarts the source
        // (the engine recreates it when this returns false).
        #[cfg(windows)]
        if *gpu_path != self.gpu_path {
            return false;
        }
        let fps = match self.canvas_fps {
            0 => *fps,
            most => (*fps).min(most),
        };
        let next = Wanted::new(url, *width, *height, fps, css);
        let mut wanted = self.wanted.lock();
        if wanted.0 != next {
            if !self.auto {
                self.capture.set(next.width, next.height);
            }
            *wanted = (next, Instant::now());
        }
        true
    }

    fn pids(&self) -> Vec<u32> {
        match &self.browser {
            Some(b) => vec![b.pid],
            // The GPU path has no browser process of its own: the WebView2 host runs inside this
            // process, so there is nothing to account for separately.
            None => Vec::new(),
        }
    }
}

impl Drop for BrowserSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // The GPU host ends with the source (its `Drop` stops its thread and removes the profile).
        #[cfg(windows)]
        drop(self.gpu.take());
        // The shared browser ends with its last source (see `SharedBrowser::drop`).
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder as _;

    /// The tests share one browser, so they run one at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    const W: u32 = 24;
    const H: u32 = 16;

    fn rgba<F: Fn(u32, u32) -> [u8; 4]>(pixel: F) -> Vec<u8> {
        let mut out = Vec::with_capacity((W * H * 4) as usize);
        for y in 0..H {
            for x in 0..W {
                out.extend_from_slice(&pixel(x, y));
            }
        }
        out
    }

    fn encode_png(rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(rgba, W, H, image::ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn encode_webp(rgba: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut out)
            .write_image(rgba, W, H, image::ExtendedColorType::Rgba8)
            .unwrap();
        out
    }

    fn encode_jpeg(rgb: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95)
            .encode(rgb, W, H, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    fn decode(bytes: &[u8], classify: bool) -> Decoded {
        decode_frame(
            bytes,
            &mut FramePool::default(),
            &mut Vec::new(),
            &mut PngReader::default(),
            classify,
            false,
        )
        .expect("decodes")
    }

    #[test]
    fn repeat_filter_drops_identical_payloads_only() {
        let mut filter = RepeatFilter::default();
        let first = "first-frame".to_string();
        let ptr = first.as_ptr();
        assert!(!filter.is_repeat_owned(first));
        assert_eq!(
            filter.last.as_ptr(),
            ptr,
            "the parsed payload is moved, not copied"
        );
        assert!(filter.is_repeat_owned("first-frame".to_string()));
        assert!(!filter.is_repeat_owned("second-frame".to_string()));
        assert!(filter.is_repeat_owned("second-frame".to_string()));
        // A reset (navigation or format change) must not skip the next picture.
        filter.reset();
        assert!(!filter.is_repeat_owned("second-frame".to_string()));
    }

    #[test]
    fn decodes_png_to_bgra_and_keeps_alpha() {
        let png = encode_png(&rgba(|x, y| {
            [10, 20, 30, if (x + y) % 2 == 0 { 255 } else { 0 }]
        }));
        let f = decode(&png, true);
        assert_eq!((f.frame.width, f.frame.height), (W, H));
        // Straight-alpha BGRA: R and B swapped, alpha untouched.
        assert_eq!(&f.frame.data[..4], &[30, 20, 10, 255]);
        assert_eq!(&f.frame.data[4..8], &[30, 20, 10, 0]);
        // Some pixels are transparent, so the page must stay on a lossless format.
        assert!(!f.opaque);
    }

    /// Every row filter, against the general decoder, on a picture where they all matter.
    #[test]
    fn the_quick_png_reader_agrees_with_the_general_one() {
        let (w, h) = (67u32, 41u32);
        let noise = |x: u32, y: u32, c: u32| {
            let v = (x * 7 + y * 13 + c * 31) ^ (x * y + c);
            (v % 256) as u8
        };
        let data: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| (0..4).map(move |c| (x, y, c))))
            .map(|(x, y, c)| if y % 9 == 4 { 0 } else { noise(x, y, c) })
            .collect();
        use image::codecs::png::{CompressionType, FilterType, PngEncoder};
        for filter in [
            FilterType::NoFilter,
            FilterType::Sub,
            FilterType::Up,
            FilterType::Avg,
            FilterType::Paeth,
            FilterType::Adaptive,
        ] {
            let mut bytes = Vec::new();
            PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, filter)
                .write_image(&data, w, h, image::ExtendedColorType::Rgba8)
                .unwrap();
            let quick = PngReader::default()
                .decode(&bytes, &mut FramePool::default(), true, false)
                .expect("reads it");
            let general = decode_with(
                image::codecs::png::PngDecoder::new(Cursor::new(&bytes)).unwrap(),
                &mut FramePool::default(),
                &mut Vec::new(),
                true,
                false,
            )
            .unwrap();
            assert_eq!(quick.frame.data, general.frame.data, "{filter:?}");
            assert_eq!(quick.opaque, general.opaque);
            // Cut short or damaged, it says so instead of making something up.
            for cut in [0, 7, 20, bytes.len() / 2] {
                assert!(PngReader::default()
                    .decode(&bytes[..cut], &mut FramePool::default(), true, false)
                    .is_none());
            }
        }
    }

    #[test]
    fn classifies_a_fully_opaque_frame() {
        let opaque_rgba = rgba(|x, y| [x as u8, y as u8, 90, 255]);
        let png = encode_png(&opaque_rgba);
        assert!(decode(&png, true).opaque);
        // The same picture in WebP is opaque too.
        assert!(decode(&encode_webp(&opaque_rgba), true).opaque);
        // Ask for alpha twice: still opaque.
        assert!(decode(&encode_png(&rgba(|_, _| [1, 2, 3, 255])), true).opaque);
    }

    #[test]
    fn decodes_jpeg_straight_to_opaque_bgra() {
        // A smooth gradient: JPEG's chroma subsampling stays well within the tolerance.
        let rgb: Vec<u8> = (0..H)
            .flat_map(|y| (0..W).flat_map(move |x| [(x * 8) as u8, (y * 10) as u8, 100]))
            .collect();
        let jpeg = encode_jpeg(&rgb);
        let f = decode(&jpeg, true);
        assert_eq!((f.frame.width, f.frame.height), (W, H));
        // JPEG has no alpha; the BGRA conversion sets it.
        assert!(f
            .frame
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[3] == 255));
        // The colour is close to the source, in BGRA order.
        for (i, px) in f.frame.data.as_chunks::<4>().0.iter().enumerate() {
            let src = &rgb[i * 3..i * 3 + 3];
            let diff = |a: u8, b: u8| (a as i32 - b as i32).abs();
            assert!(diff(px[2], src[0]) < 24, "red at {i}");
            assert!(diff(px[1], src[1]) < 24, "green at {i}");
            assert!(diff(px[0], src[2]) < 24, "blue at {i}");
        }
        // JPEG pixels are opaque by construction; no alpha scan is needed.
        assert!(f.opaque);
    }

    #[test]
    fn jpeg_decoding_reuses_its_buffers() {
        let jpeg = encode_jpeg(&vec![120u8; (W * H * 3) as usize]);
        let mut pool = FramePool::default();
        let mut rgb = Vec::new();
        let first = decode_frame(
            &jpeg,
            &mut pool,
            &mut rgb,
            &mut PngReader::default(),
            false,
            true,
        )
        .expect("first");
        let second = decode_frame(
            &jpeg,
            &mut pool,
            &mut rgb,
            &mut PngReader::default(),
            false,
            true,
        )
        .expect("second");
        assert_eq!(first.frame.width, second.frame.width);
        // The RGB scratch was filled once, then reused (its capacity survives).
        assert_eq!(rgb.len(), (W * H * 3) as usize);
        assert!(rgb.capacity() >= rgb.len());
        assert_eq!(first.frame.data.len(), second.frame.data.len());
    }

    #[test]
    fn geometry_uses_the_viewport_as_a_size_hint() {
        let g = FrameGeometry::from_metadata(&json!({
            "deviceWidth": 1920,
            "deviceHeight": 1080,
            "pageScaleFactor": 1,
            "offsetTop": 0,
            "scrollOffsetX": 0,
            "scrollOffsetY": 0
        }))
        .expect("metadata");
        assert_eq!((g.offset_top, g.scroll_x, g.scroll_y), (0.0, 0.0, 0.0));
        assert_eq!(g.pixel_size(1920, 1080), (1920, 1080));
        // maxWidth/maxHeight scale the viewport down; the hint follows.
        assert_eq!(g.pixel_size(960, 540), (960, 540));
        let big = FrameGeometry {
            device_width: 3840,
            device_height: 2160,
            ..g
        };
        assert_eq!(big.pixel_size(1920, 1080), (1920, 1080));
        // A malformed metadata block is ignored rather than failing the frame.
        assert!(FrameGeometry::from_metadata(&json!({})).is_none());
    }

    /// Diagnostic only: runs the real source for a few seconds on a static and an animated page
    /// and prints the `FERROUS_CAPTURE_STATS=1` lines (set that in the environment). Run it once
    /// normally (an opaque animated page ends up on JPEG), then with `FERROUS_BROWSER_LOSSLESS=1`
    /// for the lossless picture this source used to decode:
    /// `$env:FERROUS_CAPTURE_STATS='1'; cargo test -p ferrous-capture bench_live_capture -- --ignored --nocapture`
    #[test]
    #[ignore = "starts a browser and prints capture stats; run with --ignored --nocapture"]
    fn bench_live_capture() {
        struct StderrLogger;
        impl log::Log for StderrLogger {
            fn enabled(&self, metadata: &log::Metadata) -> bool {
                metadata.level() <= log::Level::Info
            }
            fn log(&self, record: &log::Record) {
                eprintln!("[{}] {}", record.level(), record.args());
            }
            fn flush(&self) {}
        }
        static LOGGER: StderrLogger = StderrLogger;
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = log::set_logger(&LOGGER);
            log::set_max_level(log::LevelFilter::Info);
        });
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // Both pages are fully opaque, so the source may switch them to JPEG.
        let static_page = "data:text/html,<html><body style='margin:0'><div style='width:100vw;height:100vh;background:%23123456'></div></body></html>";
        let animated_page = "data:text/html,<html><body style='margin:0;background:%23001020'><script>let n=0;setInterval(()=>{document.body.style.background=`rgb(${n++%256},40,80)`},16)</script>";
        for (label, page) in [("static", static_page), ("animated", animated_page)] {
            eprintln!("--- {label} page, 1920x1080@60 for 8 s ---");
            let mut src =
                BrowserSource::start(page, 1920, 1080, 60, "", false).expect("start browser");
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
                let _ = src.latest_frame();
            }
        }
    }

    /// Diagnostic only: a see-through overlay that repaints every frame (the shape of a like
    /// counter or gift jar), captured at its full 1920x1080 page size versus auto-sized to the
    /// 400x225 it is shown at (800x450, 2x supersample). Prints the `FERROUS_CAPTURE_STATS=1`
    /// lines for each:
    /// `$env:FERROUS_CAPTURE_STATS='1'; cargo test --release -p ferrous-capture bench_auto_size_overlay -- --ignored --nocapture`
    #[test]
    #[ignore = "starts a browser and prints capture stats; run with --ignored --nocapture"]
    fn bench_auto_size_overlay() {
        struct StderrLogger;
        impl log::Log for StderrLogger {
            fn enabled(&self, metadata: &log::Metadata) -> bool {
                metadata.level() <= log::Level::Info
            }
            fn log(&self, record: &log::Record) {
                eprintln!("[{}] {}", record.level(), record.args());
            }
            fn flush(&self) {}
        }
        static LOGGER: StderrLogger = StderrLogger;
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let _ = log::set_logger(&LOGGER);
            log::set_max_level(log::LevelFilter::Info);
        });
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // No opaque body background, so Chromium keeps the page on the RGBA PNG path.
        let page = "data:text/html,<html><body style='margin:0;overflow:hidden;font:28px sans-serif;color:white'>\
            <div id=a style='position:absolute;left:40px;top:120px;width:420px;height:160px;border-radius:24px;\
            background:rgba(40,20,90,.7);padding:20px'>Likes <b id=n>0</b></div>\
            <script>let n=0;const el=document.getElementById('n');const a=document.getElementById('a');\
            function f(){el.textContent=String(n++);a.style.transform=`translateX(${40*Math.sin(n/20)}px)`;\
            requestAnimationFrame(f)}f()</script></body></html>";
        let shown = (400.0f32, 225.0f32);
        let auto = ferrous_core::scene::browser_capture_size(
            (1920, 1080),
            (shown.0 / 1920.0, shown.1 / 1080.0),
        );
        for (label, capture) in [
            ("off (full page)", None),
            ("on (shown 400x225)", Some(auto)),
        ] {
            eprintln!(
                "--- auto-size {label}: 1920x1080 transparent animated page @30 fps, 12 s ---"
            );
            let mut src = if let Some(capture) = capture {
                BrowserSource::start_auto(page, (1920, 1080), capture, 30, "", false)
                    .expect("start browser")
                    .0
            } else {
                BrowserSource::start(page, 1920, 1080, 30, "", false).expect("start browser")
            };
            let end = Instant::now() + Duration::from_secs(12);
            let mut last = (0, 0);
            while Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
                if let Some(f) = src.latest_frame() {
                    last = (f.width, f.height);
                }
            }
            eprintln!("--- auto-size {label}: last frame {last:?}");
        }
    }

    /// Diagnostic only: processor time of a typical see-through overlay (a chat box and an alert that
    /// keep moving), for this process and for the browser. Linux only (`/proc`).
    /// `cargo test --release -p ferrous-capture bench_overlay -- --ignored --nocapture`
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "starts a browser and measures for a while; run with --ignored --nocapture"]
    fn bench_overlay() {
        // Clock ticks (10 ms) used by a process, and by every browser process under it.
        fn ticks(stat: &str) -> u64 {
            let rest = stat.rsplit(") ").next().unwrap_or("");
            rest.split(' ')
                .skip(11)
                .take(2)
                .flat_map(str::parse::<u64>)
                .sum()
        }
        fn browser_ticks() -> u64 {
            std::fs::read_dir("/proc")
                .unwrap()
                .flatten()
                .filter_map(|d| std::fs::read_to_string(d.path().join("stat")).ok())
                .filter(|s| s.contains("chrom") || s.contains("headless_shell"))
                .map(|s| ticks(&s))
                .sum()
        }
        let _one = SERIAL.lock();
        let page = "data:text/html,<html><body style='margin:0;overflow:hidden;font:28px sans-serif;color:white'>\
            <div id=a style='position:absolute;left:40px;top:120px;width:420px;height:160px;border-radius:24px;\
            background:rgba(40,20,90,.7);padding:20px'>New follower<br><b>somebody</b></div>\
            <div id=c style='position:absolute;right:40px;bottom:60px;width:460px;height:520px;padding:16px;\
            background:rgba(0,0,0,.45)'></div><script>let n=0;function f(){n++;\
            a.style.transform=`translateX(${40*Math.sin(n/20)}px)`;\
            if(n%2530==0){c.innerHTML=Array.from({length:12},(_,i)=>`<div>viewer${n/30+i}: hello there</div>`).join('')}\
            requestAnimationFrame(f)}f()</script>";
        for fps in [30, 60] {
            let mut src =
                BrowserSource::start(page, 1920, 1080, fps, "", false).expect("start browser");
            std::thread::sleep(Duration::from_secs(2));
            let _ = src.latest_frame();
            std::thread::sleep(Duration::from_millis(500));
            let own = || ticks(&std::fs::read_to_string("/proc/self/stat").unwrap());
            let (o, b, n) = (own(), browser_ticks(), src.frame_serial().unwrap());
            let (mut held, mut rows, mut drawn) = (Arc::new(Vec::new()), 0usize, 0usize);
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(8) {
                std::thread::sleep(Duration::from_millis(16));
                let Some(f) = src.latest_frame() else {
                    continue;
                };
                if !Arc::ptr_eq(&held, &f.data) {
                    let changed = f.changes.as_ref().and_then(|c| c.since(&held));
                    rows += changed.map_or(f.height, |r| r.end - r.start) as usize;
                    drawn += 1;
                    held = f.data;
                }
            }
            eprintln!(
                "rows that changed: {:.0} of 1080",
                rows as f64 / drawn.max(1) as f64
            );
            let secs = t.elapsed().as_secs_f64();
            let n = src.frame_serial().unwrap() - n;
            eprintln!(
                "{fps} fps cap: {:.1} pictures/s; own {:.1}% of a core ({:.1} ms a picture); browser {:.0}%",
                n as f64 / secs,
                (own() - o) as f64 / secs,
                (own() - o) as f64 * 10.0 / n.max(1) as f64,
                (browser_ticks() - b) as f64 / secs
            );
        }
    }

    /// Interleaved A/B at overlay and canvas sizes, including alpha-heavy and sparse pages.
    #[test]
    #[ignore = "prints PNG decoder timings; run with --ignored --nocapture"]
    fn bench_png_decoder_crossover() {
        const ITERS: u32 = 80;
        for (w, h) in [(801u32, 451u32), (1920, 1080)] {
            let mut mixed = vec![0u8; (w * h * 4) as usize];
            let mut sparse = vec![0u8; mixed.len()];
            for y in 0..h {
                for x in 0..w {
                    let p = ((y * w + x) * 4) as usize;
                    mixed[p..p + 4].copy_from_slice(&[
                        (x * 255 / w) as u8,
                        (y * 255 / h) as u8,
                        ((x ^ y) & 255) as u8,
                        if x < w / 4 && y < h / 2 {
                            ((x + y) & 255) as u8
                        } else {
                            255
                        },
                    ]);
                    if x > w / 12 && x < w / 2 && y > h / 8 && y < h / 3 {
                        sparse[p..p + 4].copy_from_slice(&[28, 48, 96, 220]);
                    }
                }
            }
            for (label, rgba) in [("mixed", &mixed), ("sparse", &sparse)] {
                let mut encoded = Vec::new();
                image::codecs::png::PngEncoder::new(&mut encoded)
                    .write_image(rgba, w, h, image::ExtendedColorType::Rgba8)
                    .unwrap();
                let mut specialized = PngReader::default();
                let mut specialized_pool = FramePool::default();
                let mut general_pool = FramePool::default();
                let mut general_rgb = Vec::new();
                let mut specialized_us = 0u128;
                let mut general_us = 0u128;
                for i in 0..ITERS {
                    let fast = |reader: &mut PngReader, pool: &mut FramePool| {
                        let t = Instant::now();
                        drop(reader.decode(&encoded, pool, true, false).unwrap());
                        t.elapsed().as_micros()
                    };
                    let general = |pool: &mut FramePool, rgb: &mut Vec<u8>| {
                        let t = Instant::now();
                        drop(
                            decode_with(
                                image::codecs::png::PngDecoder::new(Cursor::new(&encoded)).unwrap(),
                                pool,
                                rgb,
                                true,
                                false,
                            )
                            .unwrap(),
                        );
                        t.elapsed().as_micros()
                    };
                    if i % 2 == 0 {
                        specialized_us += fast(&mut specialized, &mut specialized_pool);
                        general_us += general(&mut general_pool, &mut general_rgb);
                    } else {
                        general_us += general(&mut general_pool, &mut general_rgb);
                        specialized_us += fast(&mut specialized, &mut specialized_pool);
                    }
                }
                eprintln!(
                    "PNG {w}x{h} {label}: specialized {:.3} ms, general {:.3} ms",
                    specialized_us as f64 / (ITERS as f64 * 1000.0),
                    general_us as f64 / (ITERS as f64 * 1000.0)
                );
            }
        }
    }
    /// Compare both decoders on exactly the same real Edge screencast PNG.
    #[test]
    #[ignore = "starts Edge and prints an interleaved decoder comparison"]
    fn bench_edge_screencast_png_decoders() {
        let _one = SERIAL.lock();
        let browser = SharedBrowser::acquire().expect("browser");
        let mut cdp = Cdp::connect(&browser.ws_url).expect("CDP");
        let target = cdp
            .call(
                None,
                "Target.createTarget",
                json!({ "url": "about:blank", "width": 801, "height": 451, "newWindow": true }),
            )
            .unwrap();
        let attached = cdp
            .call(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target["targetId"], "flatten": true }),
            )
            .unwrap();
        let session = attached["sessionId"].as_str().unwrap().to_string();
        let s = Some(session.as_str());
        cdp.call(s, "Page.enable", json!({})).unwrap();
        cdp.call(
            s,
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": 801, "height": 451, "deviceScaleFactor": 1, "mobile": false }),
        )
        .unwrap();
        cdp.call(
            s,
            "Emulation.setDefaultBackgroundColorOverride",
            json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }),
        )
        .unwrap();
        cdp.call(
            s,
            "Page.startScreencast",
            json!({ "format": "png", "maxWidth": 801, "maxHeight": 451, "everyNthFrame": 1 }),
        )
        .unwrap();
        let url = std::env::var("FERROUS_PNG_BENCH_URL").unwrap_or_else(|_| "data:text/html,<body style='margin:0;background:transparent'><div style='width:400px;height:160px;background:rgba(20,50,100,.8);animation:a 1s linear infinite alternate'></div><style>@keyframes a{from{opacity:.4}to{opacity:1}}</style>".into());
        cdp.send(s, "Page.navigate", json!({ "url": url })).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut encoded = Vec::new();
        while Instant::now() < deadline {
            let Ok(Message::Text(text)) = cdp.ws.read() else {
                continue;
            };
            let message: Value = serde_json::from_str(&text).unwrap();
            if message["method"] == "Page.screencastFrame" {
                encoded = base64::engine::general_purpose::STANDARD
                    .decode(message["params"]["data"].as_str().unwrap())
                    .unwrap();
                cdp.send(
                    s,
                    "Page.screencastFrameAck",
                    json!({ "sessionId": message["params"]["sessionId"] }),
                )
                .unwrap();
            }
        }
        assert!(!encoded.is_empty(), "Edge sent no screencast PNG");
        let mut specialized = PngReader::default();
        let mut specialized_pool = FramePool::default();
        let mut general_pool = FramePool::default();
        let mut general_rgb = Vec::new();
        let mut specialized_us = 0u128;
        let mut general_us = 0u128;
        for i in 0..100 {
            let fast = |reader: &mut PngReader, pool: &mut FramePool| {
                let t = Instant::now();
                drop(reader.decode(&encoded, pool, true, false).unwrap());
                t.elapsed().as_micros()
            };
            let general = |pool: &mut FramePool, rgb: &mut Vec<u8>| {
                let t = Instant::now();
                drop(
                    decode_with(
                        image::codecs::png::PngDecoder::new(Cursor::new(&encoded)).unwrap(),
                        pool,
                        rgb,
                        true,
                        false,
                    )
                    .unwrap(),
                );
                t.elapsed().as_micros()
            };
            if i % 2 == 0 {
                specialized_us += fast(&mut specialized, &mut specialized_pool);
                general_us += general(&mut general_pool, &mut general_rgb);
            } else {
                general_us += general(&mut general_pool, &mut general_rgb);
                specialized_us += fast(&mut specialized, &mut specialized_pool);
            }
        }
        eprintln!(
            "Edge screencast PNG {} bytes: specialized {:.3} ms, general {:.3} ms",
            encoded.len(),
            specialized_us as f64 / 100_000.0,
            general_us as f64 / 100_000.0
        );
    }
    /// Diagnostic only: decode cost of the formats the screencast can deliver, on a 1080p
    /// synthetic page. Run with
    /// `cargo test -p ferrous-capture bench_decode_paths -- --ignored --nocapture`.
    #[test]
    #[ignore = "prints decode timings; run with --ignored --nocapture"]
    fn bench_decode_paths() {
        const BW: u32 = 1920;
        const BH: u32 = 1080;
        const ITERS: u32 = 20;
        // A page-like picture: gradient background, a few solid boxes, "text" stripes.
        let mut rgba = Vec::with_capacity((BW * BH * 4) as usize);
        for y in 0..BH {
            for x in 0..BW {
                let mut px = [
                    (x * 255 / BW) as u8,
                    (y * 255 / BH) as u8,
                    ((x ^ y) & 0xff) as u8,
                    255,
                ];
                if (200..400).contains(&x) && (150..300).contains(&y) {
                    px = [240, 240, 240, 255];
                }
                if (600..1400).contains(&x) && (400..460).contains(&y) {
                    px = if (x / 8) % 2 == 0 {
                        [10, 10, 10, 255]
                    } else {
                        [250, 250, 250, 255]
                    };
                }
                rgba.extend_from_slice(&px);
            }
        }
        let rgb: Vec<u8> = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, BW, BH, image::ExtendedColorType::Rgba8)
            .unwrap();
        let mut webp = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
            .write_image(&rgba, BW, BH, image::ExtendedColorType::Rgba8)
            .unwrap();
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode(&rgb, BW, BH, image::ExtendedColorType::Rgb8)
            .unwrap();
        drop(rgb);

        // The decode this source used before this change: decode to RGBA, then swap in place.
        fn decode_like_before(bytes: &[u8]) -> Option<VideoFrame> {
            let img = image::load_from_memory(bytes).ok()?.to_rgba8();
            let (w, h) = img.dimensions();
            let mut data = img.into_raw();
            for px in data.as_chunks_mut::<4>().0.iter_mut() {
                px.swap(0, 2);
            }
            Some(VideoFrame::new(w, h, data))
        }

        for (name, payload, classify) in [
            ("webp lossless", &webp, true),
            ("png", &png, true),
            ("jpeg q95", &jpeg, false),
        ] {
            let mut pool = FramePool::default();
            let mut scratch = Vec::new();
            let mut decode_us = 0u64;
            let mut convert_us = 0u64;
            let mut wall_us = 0u64;
            for _ in 0..ITERS {
                let t = Instant::now();
                let d = decode_frame(
                    payload,
                    &mut pool,
                    &mut scratch,
                    &mut PngReader::default(),
                    classify,
                    true,
                )
                .expect("decode");
                wall_us += u64::try_from(t.elapsed().as_micros()).unwrap_or(u64::MAX);
                decode_us += d.decode_us;
                convert_us += d.convert_us;
                drop(d);
            }
            let mut before_us = 0u64;
            for _ in 0..ITERS {
                let t = Instant::now();
                drop(decode_like_before(payload).expect("decode"));
                before_us += u64::try_from(t.elapsed().as_micros()).unwrap_or(u64::MAX);
            }
            let n = u64::from(ITERS);
            eprintln!(
                "{name}: {} KB payload, before {:.2} ms, after {:.2} ms/frame \
                 (decode {:.2}, convert {:.2})",
                payload.len() / 1024,
                before_us as f64 / n as f64 / 1000.0,
                wall_us as f64 / n as f64 / 1000.0,
                decode_us as f64 / n as f64 / 1000.0,
                convert_us as f64 / n as f64 / 1000.0,
            );
        }

        // The repeat check is a memcmp of the encoded payload, before any base64/decode work.
        let mut filter = RepeatFilter::default();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
        assert!(!filter.is_repeat(&b64));
        let t = Instant::now();
        for _ in 0..ITERS {
            assert!(filter.is_repeat(&b64));
        }
        eprintln!(
            "identical-frame check: {:.3} ms/frame ({} KB base64)",
            t.elapsed().as_secs_f64() * 1000.0 / f64::from(ITERS),
            b64.len() / 1024
        );
    }

    #[test]
    fn renders_page_with_transparent_background() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // A red box on an otherwise empty (transparent) page.
        let page = "data:text/html,<html><body style='margin:0'><div style='width:100px;height:50px;background:%23ff0000'></div></body></html>";
        let mut src = BrowserSource::start(page, 320, 180, 30, "", false).expect("start browser");
        let mut frame = None;
        for _ in 0..450 {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(f) = src.latest_frame() {
                // Wait for the first painted frame that contains the box.
                if f.data[2] > 200 {
                    frame = Some(f);
                    break;
                }
            }
        }
        let f = frame.expect("no frame with content");
        assert_eq!((f.width, f.height), (320, 180));
        assert_eq!(&f.data[..4], &[0, 0, 255, 255], "red box at top-left");
        let i = ((150 * 320 + 300) * 4) as usize;
        assert_eq!(f.data[i + 3], 0, "page background is transparent");
    }

    #[cfg(windows)]
    #[test]
    fn gpu_host_start_failure_uses_cdp() {
        let _one = SERIAL.lock();
        if find_browser().is_none() || gpu_env_forces_cdp() {
            eprintln!("browser unavailable or GPU path disabled; skipping");
            return;
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::webview_host::FAIL_START_FOR_TEST.store(false, Ordering::Relaxed);
            }
        }
        crate::webview_host::FAIL_START_FOR_TEST.store(true, Ordering::Relaxed);
        let _reset = Reset;
        let page = "data:text/html,<body style='margin:0;background:%23ff0000'>";
        let mut src = BrowserSource::start(page, 200, 100, 30, "", true).expect("CDP fallback");
        assert!(src.gpu.is_none(), "the failed GPU host must not take over");
        assert!(src.browser.is_some(), "CDP must start instead");
        assert!(shows(&mut src, (200, 100), [0, 0, 255]));
    }

    #[cfg(windows)]
    #[test]
    fn gpu_host_failure_after_start_uses_cdp_on_retry() {
        // The GPU-less CI runner makes WebView2 fall back to software rendering, so host teardown
        // runs for many seconds and blows past any reasonable window; the test is load-sensitive
        // there and not representative. It runs on real hardware instead.
        if std::env::var_os("CI").is_some() {
            eprintln!(
                "skipping on CI: WebView2 host teardown is load-sensitive on the GPU-less runner"
            );
            return;
        }
        let _one = SERIAL.lock();
        if find_browser().is_none() || gpu_env_forces_cdp() {
            eprintln!("browser unavailable or GPU path disabled; skipping");
            return;
        }
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                crate::webview_host::FAIL_AFTER_READY_FOR_TEST.store(false, Ordering::Relaxed);
            }
        }
        let page = "data:text/html,<body style='margin:0;background:%23ff0000'>postready-test";
        crate::webview_host::FAIL_AFTER_READY_FOR_TEST.store(true, Ordering::Relaxed);
        let _reset = Reset;
        let first = BrowserSource::start(page, 200, 100, 30, "", true).expect("GPU host start");
        // The host thread clears its alive flag only after WebView2 teardown finishes, and that
        // teardown is slow and load-dependent (browser-process shutdown). The deadline is a hang
        // guard, not a timing guarantee: the notice must happen, and the logged time makes a
        // regression visible. Measured here at ~70-85 ms; CI runners can be far slower.
        let start = Instant::now();
        let mut noticed: Option<Duration> = None;
        while start.elapsed() < Duration::from_secs(15) {
            if !first.is_alive() {
                noticed = Some(start.elapsed());
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        match noticed {
            Some(w) => eprintln!("host-death notice took {w:?}"),
            None => panic!("the failed host must be noticed within 15 s"),
        }
        drop(first);
        crate::webview_host::FAIL_AFTER_READY_FOR_TEST.store(false, Ordering::Relaxed);
        let mut retry = BrowserSource::start(page, 200, 100, 30, "", true).expect("CDP retry");
        assert!(
            retry.gpu.is_none(),
            "a failed host must not restart immediately"
        );
        assert!(retry.browser.is_some(), "CDP must take over");
        assert!(shows(&mut retry, (200, 100), [0, 0, 255]));
    }

    /// The GPU handoff end to end: the page renders in the WebView2 host and the picture is handed
    /// over as a shared GPU texture (no CPU pixels). Needs an interactive session and the WebView2
    /// runtime; the CDP fallback would leave `latest_gpu_frame` empty forever, so this proves the
    /// host actually took over. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "starts a WebView2 host; run with --ignored --nocapture"]
    fn gpu_path_hands_over_a_picture() {
        let _one = SERIAL.lock();
        // An animation keeps painting, so the host publishes frames (a static page yields ~2).
        let page = "data:text/html,<html><body style='margin:0'><div style='width:64px;height:64px;background:%230000ff;animation:a 1s linear infinite alternate'></div><style>@keyframes a{from{opacity:0.6}to{opacity:1}}</style></body></html>";
        let mut src = BrowserSource::start(page, 320, 180, 30, "", true).expect("start");
        let mut frame = None;
        let mut polls = 0u32;
        for _ in 0..450 {
            std::thread::sleep(Duration::from_millis(100));
            polls += 1;
            if let Some(f) = src.latest_gpu_frame() {
                frame = Some(f);
                break;
            }
        }
        let f = frame.unwrap_or_else(|| {
            panic!(
                "no GPU frame in {polls} polls; the host did not take over (the session may not be able to host a webview)"
            )
        });
        assert_eq!((f.width, f.height), (320, 180));
        assert!(f.gpu.is_some(), "the picture is a shared GPU texture");
        assert!(f.data.is_empty(), "a GPU frame carries no CPU pixels");
        // The serial advances only on real repaints, and the source stays alive.
        let first = src.frame_serial();
        std::thread::sleep(Duration::from_secs(1));
        assert!(
            src.frame_serial() > first,
            "the serial advances while the page animates"
        );
        assert!(src.is_alive());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "starts an animated WebView2 host; run with --ignored --nocapture"]
    fn gpu_browser_caps_fps_and_restarts_on_settled_edits() {
        let _one = SERIAL.lock();
        let page = "data:text/html,<html><body style='margin:0'><div style='width:64px;height:64px;background:%230000ff;animation:a 1s linear infinite alternate'></div><style>@keyframes a{from{opacity:0.6}to{opacity:1}}</style></body></html>";
        let mut source =
            BrowserSource::start(page, 320, 180, 30, "body{color:#00ff00}", true).expect("host");
        let deadline = Instant::now() + Duration::from_secs(5);
        while source.frame_serial() == Some(0) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            source.latest_gpu_frame().is_some(),
            "the GPU host must paint"
        );
        let before = source.frame_serial().unwrap();
        std::thread::sleep(Duration::from_secs(5));
        let frames = source.frame_serial().unwrap() - before;
        eprintln!("30 fps WebView host: {frames} frames in 5 s");
        // A display-off desktop can throttle WebView paints even when the GPU is idle. The
        // requested cap must hold in either state; a 30 fps minimum needs an active display.
        assert!(frames > 0, "the host must keep painting");
        assert!(frames <= 180, "requested 30 fps: {frames}");
        let changed = ferrous_core::SourceConfig::Browser {
            url: page.into(),
            width: 320,
            height: 180,
            fps: 30,
            css: "body{color:#0000ff}".into(),
            auto_size: false,
            gpu_path: true,
        };
        assert!(source.update(&changed), "the edit debounces while typing");
        std::thread::sleep(SETTLE + Duration::from_millis(30));
        assert!(
            !source.is_alive(),
            "the settled CSS edit recreates the GPU host"
        );
        drop(source);

        let (source, capture) =
            BrowserSource::start_auto(page, (320, 180), (320, 180), 30, "", true).expect("auto");
        capture.set(200, 100);
        assert!(source.is_alive(), "a live resize debounces");
        std::thread::sleep(SETTLE + Duration::from_millis(30));
        assert!(
            !source.is_alive(),
            "the settled capture size recreates the GPU host"
        );
    }

    #[test]
    #[ignore = "starts two WebView2 hosts; run with --ignored --nocapture"]
    fn two_gpu_browser_sources_share_a_process_group() {
        let _one = SERIAL.lock();
        let page = "data:text/html,<html><body style='margin:0'><div style='width:64px;height:64px;background:%230000ff;animation:a 1s linear infinite alternate'></div><style>@keyframes a{from{opacity:0.6}to{opacity:1}}</style></body></html>";
        let mut sources = [
            BrowserSource::start(page, 320, 180, 60, "", true).expect("first host"),
            BrowserSource::start(page, 320, 180, 60, "", true).expect("second host"),
        ];
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if sources.iter_mut().all(|s| {
                s.latest_gpu_frame()
                    .is_some_and(|frame| frame.gpu.is_some())
            }) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(sources.iter_mut().all(|s| {
            s.latest_gpu_frame()
                .is_some_and(|frame| frame.gpu.is_some())
        }));
        let prefix = format!("ferrous-webview2-{}-", std::process::id());
        let profiles = std::fs::read_dir(std::env::temp_dir())
            .expect("temp folder")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
            .count();
        assert_eq!(profiles, 1, "both hosts use one WebView2 process group");
        let before = [sources[0].frame_serial(), sources[1].frame_serial()];
        std::thread::sleep(Duration::from_secs(5));
        let advances = [
            sources[0].frame_serial().unwrap() - before[0].unwrap(),
            sources[1].frame_serial().unwrap() - before[1].unwrap(),
        ];
        eprintln!(
            "two WebView2 hosts: {} and {} frames in 5 s",
            advances[0], advances[1]
        );
        assert!(
            advances.iter().all(|&frames| frames >= 225),
            "the frame-arrival wake should sustain a 60 fps page: {advances:?}"
        );
    }
    #[test]
    fn decodes_nothing_while_nobody_polls() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // A page that repaints 10 times a second, its tick count in the red channel: a source that keeps
        // decoding shows ticks from the whole wait, one that stops while unasked shows about a second's.
        // A CSS animation needs no script (and runs off the compositor), and red = 32 + (tenths % 200).
        let page = "data:text/html,<html><body style='margin:0'><div style='width:64px;height:64px;background:rgb(32,0,0);animation:a 20s linear infinite'></div><style>@keyframes a{from{background:rgb(32,0,0)}to{background:rgb(232,0,0)}}</style></body></html>";
        let mut src = BrowserSource::start(page, 120, 80, 60, "", false).expect("start browser");
        let mut first = None;
        for _ in 0..450 {
            std::thread::sleep(Duration::from_millis(100));
            // The animated div is the only red pixel; early frames are the blank page before it loads.
            // Widened to u16: the red channel can be 235+, and `u8 + 20` overflows in a debug build.
            if let Some(f) = src
                .latest_frame()
                .filter(|f| f.data[3] == 255 && u16::from(f.data[2]) > u16::from(f.data[0]) + 20)
            {
                first = Some(f);
                break;
            }
        }
        let Some(first) = first else {
            eprintln!("no painted frame; skipping");
            return;
        };
        let r0 = first.data[2] as i32;
        // Nothing samples the source for 6 s: 1 s of decoding at most, not 6.
        std::thread::sleep(Duration::from_secs(6));
        let last = src.latest_frame().expect("the last picture is kept");
        let last_red = last.data[2] as i32;
        let ticks = (last_red - r0).rem_euclid(200);
        assert!(
            ticks <= 30,
            "frames kept being decoded while nothing sampled the source ({ticks} ticks in 6 s; red went {r0} -> {last_red})"
        );
        // Sampling again restarts it, so a preview that wakes up isn't left on the old picture.
        // The CSS animation runs on wall-clock time, so the first fresh picture can have jumped by
        // the whole pause (60+ ticks, past a fixed window from the pre-pause picture); continued
        // motion after that first fresh picture is what proves the source resumed.
        // The failure message carries the observed state (run-6 follow-up): a bare "didn't resume"
        // spends a rerun to attribute it; frames-arrived plus the observed red movement does not.
        let mut fresh: Option<i32> = None;
        let mut resumed = false;
        let mut polls = 0u32;
        let mut frames = 0u32;
        let mut moved_min = i32::MAX;
        let mut moved_max = i32::MIN;
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            polls += 1;
            if let Some(f) = src.latest_frame() {
                frames += 1;
                let red = f.data[2] as i32;
                let Some(base) = fresh else {
                    if red != last_red {
                        fresh = Some(red);
                    }
                    continue;
                };
                let moved = (red - base).rem_euclid(200);
                moved_min = moved_min.min(moved);
                moved_max = moved_max.max(moved);
                if (3..60).contains(&moved) {
                    resumed = true;
                    break;
                }
            }
        }
        let movement = if fresh.is_none() {
            if frames == 0 {
                "no frame arrived in any poll".to_string()
            } else {
                format!("every frame's red stayed at the pre-pause {last_red}")
            }
        } else {
            match (moved_min, moved_max) {
                (i32::MAX, i32::MIN) => {
                    "no newer picture arrived after the first fresh one".to_string()
                }
                (lo, hi) if lo == hi => format!("every frame's red moved {lo}"),
                (lo, hi) => format!("red movement ranged {lo}..={hi}"),
            }
        };
        assert!(
            resumed,
            "the picture doesn't resume once the source is sampled again ({polls} polls, {frames} frames arrived, fresh={fresh:?}, {movement}; need a red move of 3..=59 from the first fresh picture)"
        );
    }

    #[test]
    fn sources_share_one_browser_and_it_ends_with_the_last() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        let page = |c: &str| {
            format!("data:text/html,<html><body style='margin:0'><div style='width:50px;height:50px;background:{c}'></div></body></html>")
        };
        let mut a =
            BrowserSource::start(&page("%23ff0000"), 200, 100, 30, "", false).expect("first");
        let mut b =
            BrowserSource::start(&page("%2300ff00"), 300, 150, 30, "", false).expect("second");
        assert_eq!(
            a.browser.as_ref().unwrap().pid,
            b.browser.as_ref().unwrap().pid,
            "one browser for both"
        );
        let pid = a.browser.as_ref().unwrap().pid;
        let mut got = (None, None);
        for _ in 0..450 {
            std::thread::sleep(Duration::from_millis(100));
            got = (a.latest_frame(), b.latest_frame());
            // Wait for painted frames (the first one can be the blank page before it loads).
            if got.0.as_ref().is_some_and(|f| f.data[3] == 255)
                && got.1.as_ref().is_some_and(|f| f.data[3] == 255)
            {
                break;
            }
        }
        eprintln!(
            "frames: first {} second {}",
            got.0.is_some(),
            got.1.is_some()
        );
        let (fa, fb) = (
            got.0.expect("frame from the first"),
            got.1.expect("frame from the second"),
        );
        assert_eq!((fa.width, fa.height), (200, 100));
        assert_eq!((fb.width, fb.height), (300, 150));
        assert_eq!(&fa.data[..4], &[0, 0, 255, 255], "red page");
        assert_eq!(&fb.data[..4], &[0, 255, 0, 255], "green page");
        drop(a);
        // The second keeps working with the first gone.
        std::thread::sleep(Duration::from_millis(500));
        assert!(b.is_alive());
        drop(b);
        std::thread::sleep(Duration::from_millis(500));
        #[cfg(unix)]
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "the browser ends with its last source"
        );
        let _ = pid;
    }

    #[test]
    fn a_page_that_keeps_failing_is_tried_less_and_less_often() {
        let waits: Vec<u64> = (1..=8).map(|n| patience::wait_after(n).as_secs()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60, 60]);
        let url = "test://keeps-failing";
        assert!(patience::wait(url).is_none());
        patience::failed(url, Duration::from_secs(1));
        patience::failed(url, Duration::from_secs(1));
        let left = patience::wait(url).expect("left alone for now");
        assert!(left > Duration::from_secs(2) && left <= Duration::from_secs(4));
        // It ran well for a while before it failed: that counts as the first time.
        patience::failed(url, Duration::from_secs(600));
        assert!(patience::wait(url).expect("left alone") <= Duration::from_secs(2));
    }

    #[test]
    fn the_browser_never_gets_all_the_memory() {
        const GB: u64 = 1 << 30;
        assert_eq!(most_memory(64 * GB), 8 * GB);
        assert_eq!(most_memory(8 * GB), 4 * GB);
        assert_eq!(most_memory(0), 2 * GB, "an unknown PC is a small one");
    }

    /// Waits for a picture whose first pixel is `bgr`. How long is not what these tests are about:
    /// a build machine has taken 6 s to start the browser and more than 10 for its first page.
    fn shows(src: &mut BrowserSource, size: (u32, u32), bgr: [u8; 3]) -> bool {
        let started = Instant::now();
        let mut last = None;
        while started.elapsed() < Duration::from_secs(45) {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(f) = src.latest_frame() {
                let seen = ((f.width, f.height), [f.data[0], f.data[1], f.data[2]]);
                if seen == (size, bgr) {
                    return true;
                }
                last = Some(seen);
            }
        }
        eprintln!(
            "wanted {size:?} {bgr:?}; the last picture was {last:?}, alive: {}",
            src.is_alive()
        );
        false
    }

    #[test]
    fn a_still_the_page_forgot_is_asked_for_again() {
        let ago = |s| Instant::now().checked_sub(Duration::from_secs(s));
        let mut still = Still::default();
        assert!(!still.open() && !still.lost());
        still.asked(1);
        assert!(still.open() && !still.lost());
        // The page navigated under it: at once.
        still.navigated();
        assert!(still.lost());
        still.asked(2);
        assert!(!still.lost());
        // Nothing for a while: again, but the page is still counted as silent all along.
        (still.since, still.asked) = (ago(29), ago(5));
        assert!(still.lost());
        still.asked(3);
        assert!(!still.lost() && still.owed() >= Duration::from_secs(29));
        // A slow page may answer any of them.
        assert!(!still.answered(&json!({ "id": 9 })));
        assert!(still.answered(&json!({ "id": 2, "result": {} })));
        assert!(!still.open() && still.owed() == Duration::ZERO);
    }

    /// The browser talks whenever it likes, also between a question and its answer.
    #[test]
    fn what_is_said_before_an_answer_is_kept() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let browser = std::thread::spawn(move || {
            let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            let asked: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
            for said in [
                json!({ "method": "Page.screencastFrame", "params": { "sessionId": 1 } }),
                json!({ "method": "Inspector.targetCrashed" }),
                json!({ "id": asked["id"], "result": { "ok": true } }),
                json!({ "method": "Page.loadEventFired" }),
            ] {
                ws.send(Message::text(said.to_string())).unwrap();
            }
            let _ = ws.read();
        });
        let mut cdp = Cdp::connect(&url).unwrap();
        let answer = cdp.call(None, "Page.startScreencast", json!({})).unwrap();
        assert_eq!(answer["ok"], true);
        let mut heard = Vec::new();
        while heard.len() < 3 {
            if let Some(v) = cdp.read().unwrap() {
                heard.push(v["method"].as_str().unwrap().to_string());
            }
        }
        let wanted = [
            "Page.screencastFrame",
            "Inspector.targetCrashed",
            "Page.loadEventFired",
        ];
        assert_eq!(heard, wanted);
        drop(cdp);
        browser.join().unwrap();
    }

    fn how_many_pages(browser: &SharedBrowser) -> usize {
        let all = browser.command("Target.getTargets", json!({})).unwrap();
        let all = all["targetInfos"].as_array().unwrap();
        all.iter().filter(|t| t["type"] == "page").count()
    }

    #[test]
    fn a_changed_setting_changes_the_page_that_is_there() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        let page = |c: &str| format!("data:text/html,<body style='margin:0;background:{c}'>");
        let mut src =
            BrowserSource::start(&page("%23ff0000"), 200, 100, 30, "", false).expect("start");
        assert!(shows(&mut src, (200, 100), [0, 0, 255]), "red");
        let config = |url: String, width, css: &str| ferrous_core::SourceConfig::Browser {
            url,
            width,
            height: 100,
            fps: 30,
            css: css.into(),
            auto_size: false,
            gpu_path: false,
        };
        // Typed letter by letter: every step is a change, and only the last is opened.
        let last = page("%2300ff00");
        for end in 1..=last.len() {
            assert!(src.update(&config(last[..end].into(), 200, "")));
        }
        assert!(shows(&mut src, (200, 100), [0, 255, 0]), "green");
        assert!(src.update(&config(last.clone(), 300, "")));
        assert!(shows(&mut src, (300, 100), [0, 255, 0]), "wider");
        assert!(src.update(&config(
            last.clone(),
            300,
            "body{background:#0000ff !important}"
        )));
        assert!(shows(&mut src, (300, 100), [255, 0, 0]), "its CSS");
        assert!(src.update(&config(last, 300, "")));
        assert!(shows(&mut src, (300, 100), [0, 255, 0]), "without it again");
        assert_eq!(
            how_many_pages(src.browser.as_ref().unwrap()),
            2,
            "its own and the first"
        );
    }

    #[test]
    fn a_page_that_crashes_is_noticed_and_leaves_nothing_behind() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        let red = "data:text/html,<body style='margin:0;background:%23ff0000'>";
        let mut stays = BrowserSource::start(red, 200, 100, 30, "", false).expect("start");
        assert!(shows(&mut stays, (200, 100), [0, 0, 255]));
        let crash = "chrome://crash";
        let mut src = BrowserSource::start(crash, 200, 100, 30, "", false).expect("start");
        for _ in 0..450 {
            let _ = src.latest_frame();
            if !src.is_alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!src.is_alive(), "nobody noticed");
        drop(src);
        assert!(
            BrowserSource::start(crash, 200, 100, 30, "", false).is_err(),
            "not at once again"
        );
        assert_eq!(how_many_pages(stays.browser.as_ref().unwrap()), 2);
        assert!(stays.is_alive(), "the others go on");
    }

    #[test]
    fn a_page_that_belongs_to_no_source_is_closed() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        let red = "data:text/html,<body style='margin:0;background:%23ff0000'>";
        let mut src = BrowserSource::start(red, 200, 100, 30, "", false).expect("start");
        assert!(shows(&mut src, (200, 100), [0, 0, 255]));
        for _ in 0..3 {
            src.browser
                .as_ref()
                .unwrap()
                .command("Target.createTarget", json!({ "url": "about:blank" }))
                .unwrap();
        }
        let until = Instant::now() + TIDY_EVERY * 3;
        while how_many_pages(src.browser.as_ref().unwrap()) > 2 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(how_many_pages(src.browser.as_ref().unwrap()), 2);
        assert!(src.is_alive());
    }

    #[test]
    #[ignore]
    fn stress_many_sources() {
        let page = "data:text/html,<html><body style='margin:0'><div style='width:50px;height:50px;background:red;animation:a 1s infinite alternate'></div><style>@keyframes a{to{transform:translateX(300px)}}</style></body></html>";
        let n: usize = std::env::var("N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(18);
        let srcs: Vec<_> = (0..n)
            .map(|_| BrowserSource::start(page, 1920, 1080, 60, "", false).expect("start"))
            .collect();
        std::thread::sleep(Duration::from_secs(15));
        let alive = srcs.iter().filter(|s| s.is_alive()).count();
        eprintln!("alive {alive}/{n}");
        let out = std::process::Command::new("sh").args(["-c", "echo procs $(pgrep -fc ferrous-browser-); ps -eo rss,args | grep ferrous-browser- | grep -v grep | awk '{s+=$1} END {print \"rss_mb\", s/1024}'; du -sm /tmp/ferrous-browser-* | awk '{s+=$1} END {print \"disk_mb\", s}'; uptime"]).output().unwrap();
        eprintln!("{}", String::from_utf8_lossy(&out.stdout));
    }

    #[test]
    #[ignore]
    fn probe_screencast_webp() {
        let b = SharedBrowser::acquire().unwrap();
        let page = "data:text/html,<body style='margin:0'><div style='width:300px;height:120px;background:linear-gradient(90deg,%23ff0040,%2300a0ff,%23ffee00)'></div><div style='margin:10px;width:200px;height:80px;background:rgba(10,200,90,0.37);border-radius:30px;box-shadow:0 0 25px rgba(0,0,0,0.6)'></div><p style='font:20px serif;color:%23123456'>Sharp text 12345</p>";
        for f in ["png", "webp"] {
            let mut cdp = Cdp::connect(&b.ws_url).unwrap();
            let t = cdp
                .call(
                    None,
                    "Target.createTarget",
                    json!({ "url": "about:blank", "width": 400, "height": 300, "newWindow": true }),
                )
                .unwrap();
            let a = cdp
                .call(
                    None,
                    "Target.attachToTarget",
                    json!({ "targetId": t["targetId"], "flatten": true }),
                )
                .unwrap();
            let sid = a["sessionId"].as_str().unwrap().to_string();
            let s = Some(sid.as_str());
            cdp.call(s, "Page.enable", json!({})).unwrap();
            cdp.call(
                s,
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": 400, "height": 300, "deviceScaleFactor": 1, "mobile": false }),
            )
            .unwrap();
            cdp.call(
                s,
                "Emulation.setDefaultBackgroundColorOverride",
                json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }),
            )
            .unwrap();
            cdp.call(s, "Page.startScreencast", json!({ "format": f, "quality": 100, "maxWidth": 400, "maxHeight": 300, "everyNthFrame": 1 })).unwrap();
            cdp.send(s, "Page.navigate", json!({ "url": page }))
                .unwrap();
            let end = Instant::now() + Duration::from_secs(3);
            let mut last = Vec::new();
            while Instant::now() < end {
                let Ok(Message::Text(t)) = cdp.ws.read() else {
                    continue;
                };
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["method"] == "Page.screencastFrame" {
                    last = base64::engine::general_purpose::STANDARD
                        .decode(v["params"]["data"].as_str().unwrap())
                        .unwrap();
                    cdp.send(
                        s,
                        "Page.screencastFrameAck",
                        json!({ "sessionId": v["params"]["sessionId"] }),
                    )
                    .unwrap();
                }
            }
            eprintln!("{f}: last frame {} bytes", last.len());
            std::fs::write(format!("/tmp/probe.{f}"), &last).unwrap();
        }
    }

    /// Diagnostic only: the same opaque page delivered losslessly and as JPEG, compared pixel for
    /// pixel (the visual-diff check for the JPEG switch). Run with
    /// `cargo test -p ferrous-capture probe_screencast_jpeg_visual_diff -- --ignored --nocapture`.
    #[test]
    #[ignore = "starts a browser and prints a visual diff"]
    fn probe_screencast_jpeg_visual_diff() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        let browser = SharedBrowser::acquire().unwrap();
        const W: u32 = 1280;
        const H: u32 = 720;
        // A page with text, a hard-edged gradient and a translucent panel over an opaque body:
        // the content most likely to show JPEG artifacts.
        let page = "data:text/html,<body style='margin:0;background:%23101828;color:%23e8eef7'><div style='font:24px sans-serif;padding:32px'>Sharp text 0123456789 - Ferrous browser source</div><div style='margin:8px 32px;width:760px;height:160px;background:linear-gradient(90deg,%23ff0040,%2300a0ff,%23ffee00)'></div><div style='margin:16px 32px;width:420px;height:140px;border-radius:24px;background:rgba(255,255,255,0.18);border:2px solid white'></div></body>";
        let capture = |format: &str, quality: u32| -> VideoFrame {
            let mut cdp = Cdp::connect(&browser.ws_url).unwrap();
            let t = cdp
                .call(
                    None,
                    "Target.createTarget",
                    json!({ "url": "about:blank", "width": W, "height": H, "newWindow": true }),
                )
                .unwrap();
            let target_id = t["targetId"].as_str().unwrap().to_string();
            let a = cdp
                .call(
                    None,
                    "Target.attachToTarget",
                    json!({ "targetId": target_id, "flatten": true }),
                )
                .unwrap();
            let session = a["sessionId"].as_str().unwrap().to_string();
            let s = Some(session.as_str());
            cdp.call(s, "Page.enable", json!({})).unwrap();
            cdp.call(
                s,
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": W, "height": H, "deviceScaleFactor": 1, "mobile": false }),
            )
            .unwrap();
            cdp.call(
                s,
                "Emulation.setDefaultBackgroundColorOverride",
                json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } }),
            )
            .unwrap();
            cdp.call(
                s,
                "Page.startScreencast",
                json!({
                    "format": format,
                    "quality": quality,
                    "maxWidth": W,
                    "maxHeight": H,
                    "everyNthFrame": 1
                }),
            )
            .unwrap();
            cdp.send(s, "Page.navigate", json!({ "url": page }))
                .unwrap();
            let end = Instant::now() + Duration::from_secs(3);
            let mut last = Vec::new();
            while Instant::now() < end {
                let Ok(Message::Text(t)) = cdp.ws.read() else {
                    continue;
                };
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["method"] == "Page.screencastFrame" {
                    last = base64::engine::general_purpose::STANDARD
                        .decode(v["params"]["data"].as_str().unwrap())
                        .unwrap();
                    cdp.send(
                        s,
                        "Page.screencastFrameAck",
                        json!({ "sessionId": v["params"]["sessionId"] }),
                    )
                    .unwrap();
                }
            }
            let _ = cdp.send(None, "Target.closeTarget", json!({ "targetId": target_id }));
            assert!(!last.is_empty(), "no {format} frame");
            decode_frame(
                &last,
                &mut FramePool::default(),
                &mut Vec::new(),
                &mut PngReader::default(),
                true,
                false,
            )
            .expect("decodes")
            .frame
        };

        let lossless = capture("webp", 100);
        for quality in [95u32, 100] {
            let jpeg = capture("jpeg", quality);
            assert_eq!(
                (lossless.width, lossless.height),
                (jpeg.width, jpeg.height),
                "the two formats must describe the same frame"
            );
            let px = lossless.data.as_chunks::<4>().0;
            let jp = jpeg.data.as_chunks::<4>().0;
            let mut sum = 0u64;
            let mut mse = 0f64;
            let mut max = 0i32;
            let (mut over8, mut over16) = (0usize, 0usize);
            for (a, b) in px.iter().zip(jp) {
                let mut worst = 0i32;
                for c in 0..3 {
                    let d = (a[c] as i32 - b[c] as i32).abs();
                    sum += d as u64;
                    mse += f64::from(d * d);
                    worst = worst.max(d);
                }
                max = max.max(worst);
                over8 += usize::from(worst > 8);
                over16 += usize::from(worst > 16);
            }
            let n = (lossless.width * lossless.height) as f64;
            let mean = sum as f64 / (n * 3.0);
            let psnr = if mse == 0.0 {
                f64::INFINITY
            } else {
                10.0 * (255.0 * 255.0 * n * 3.0 / mse).log10()
            };
            eprintln!(
                "jpeg q{quality} vs lossless webp ({}x{}): mean abs {mean:.2}/255, max {max}, \
                 PSNR {psnr:.1} dB, >8 on {:.3}% of pixels, >16 on {:.3}%",
                lossless.width,
                lossless.height,
                over8 as f64 / n * 100.0,
                over16 as f64 / n * 100.0,
            );
            assert!(
                jp.iter().all(|p| p[3] == 255),
                "JPEG frames are opaque by construction"
            );
            // Diagnostic, but a big regression should not pass unnoticed.
            assert!(mean < 8.0, "JPEG q{quality} drifted too far from lossless");
        }
    }

    #[test]
    fn fps_cap_skips_paints() {
        assert_eq!(every_nth_frame(0), 1, "0 = uncapped");
        assert_eq!(every_nth_frame(60), 1);
        assert_eq!(every_nth_frame(30), 2);
        assert_eq!(every_nth_frame(20), 3);
        assert_eq!(every_nth_frame(15), 4);
        assert_eq!(every_nth_frame(10), 6);
        assert_eq!(every_nth_frame(1), 60);
    }

    /// The capture size follows the item while the page keeps running (the screencast is
    /// restarted, never navigated), so a resize keeps the page's state.
    #[test]
    fn auto_size_resizes_capture_without_restarting_the_page() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // An animation keeps painting, so the screencast sends frames at the new size at once.
        let page = "data:text/html,<html><body style='margin:0;background:%23fff'><div style='width:64px;height:64px;background:%230000ff;animation:a 1s linear infinite alternate'></div><style>@keyframes a{from{opacity:0.6}to{opacity:1}}</style></body></html>";
        let (mut src, size) =
            BrowserSource::start_auto(page, (640, 360), (160, 90), 60, "", false).expect("start");
        // Both waits self-report the observed state on failure (run-6 follow-up): which sizes
        // actually arrived, how many frames, how long was polled - a bare "no frame" spends a
        // rerun to attribute it.
        let mut first = None;
        let mut polls = 0u32;
        let mut sizes: std::collections::BTreeMap<(u32, u32), u32> = Default::default();
        for _ in 0..450 {
            std::thread::sleep(Duration::from_millis(100));
            polls += 1;
            if let Some(f) = src.latest_frame() {
                *sizes.entry((f.width, f.height)).or_default() += 1;
                if (f.width, f.height) == (160, 90) {
                    first = Some(f);
                    break;
                }
            }
        }
        assert!(
            first.is_some(),
            "no 160x90 frame from the first capture ({} polls, {} frames seen, sizes: {}, source alive: {})",
            polls,
            sizes.values().sum::<u32>(),
            summarize_sizes(&sizes),
            src.is_alive()
        );
        size.set(320, 180);
        let mut resized = None;
        let mut resize_polls = 0u32;
        let mut resize_sizes: std::collections::BTreeMap<(u32, u32), u32> = Default::default();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(100));
            resize_polls += 1;
            if let Some(f) = src.latest_frame() {
                *resize_sizes.entry((f.width, f.height)).or_default() += 1;
                if (f.width, f.height) == (320, 180) {
                    resized = Some(f);
                    break;
                }
            }
        }
        assert!(
            resized.is_some(),
            "the capture size did not follow the item while it ran ({} polls, {} frames seen, sizes: {}, source alive: {})",
            resize_polls,
            resize_sizes.values().sum::<u32>(),
            summarize_sizes(&resize_sizes),
            src.is_alive()
        );
        assert!(src.is_alive(), "the page kept running");
    }

    /// The observed frame sizes and their counts, for a timing assert's failure message.
    fn summarize_sizes(seen: &std::collections::BTreeMap<(u32, u32), u32>) -> String {
        if seen.is_empty() {
            return "none".to_string();
        }
        seen.iter()
            .map(|((w, h), n)| format!("{w}x{h}={n}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// A UI-like frame: flat areas, text-sized detail, edges and a photo-like patch, so the
    /// decode timing covers what a browser overlay actually contains.
    fn ui_like_png(width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (width as usize, height as usize);
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 3;
                let (r, g, b) = if x < w / 3 {
                    // A gradient panel.
                    ((x * 255 / w.max(1)) as u8, 40, 120)
                } else if x < 2 * w / 3 {
                    // Bold "text": vertical strokes of varying thickness.
                    if (x / 3) % 7 == 0 || (y / 21) % 5 == 0 {
                        (245, 245, 245)
                    } else {
                        (24, 26, 30)
                    }
                } else {
                    // Photo-like noise.
                    let n = ((x * 7919 + y * 104_729) % 251) as u8;
                    (n, n.wrapping_add(30), n.wrapping_mul(3))
                };
                rgb[i..i + 3].copy_from_slice(&[r, g, b]);
            }
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgb, width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        png
    }

    /// Run with `cargo test -p ferrous-capture --lib measure_decode_sizes -- --ignored --nocapture`
    /// to print the before/after cost of decoding a captured frame at each size.
    #[test]
    #[ignore = "prints decode timings; run with --ignored --nocapture"]
    fn measure_decode_sizes() {
        for (w, h) in [
            (640, 360),
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
        ] {
            let png = ui_like_png(w, h);
            let n = 5;
            let t = Instant::now();
            for _ in 0..n {
                let f = decode(&png, false).frame;
                assert_eq!((f.width, f.height), (w, h));
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0 / n as f64;
            eprintln!(
                "{w}x{h}: {} bytes, {ms:.2} ms per decoded frame ({} bytes/frame BGRA)",
                png.len(),
                f64::from(w * h * 4)
            );
        }
    }

    /// Exact area-averaged downscale of an opaque BGRA frame, standing in for the compositor's
    /// shrink filter (`ScaleFilter::Auto` averages the pixels each output pixel covers).
    fn downscale_area(src: &VideoFrame, dw: u32, dh: u32) -> VideoFrame {
        let mut out = vec![0u8; dw as usize * dh as usize * 4];
        let (sw, sh) = (src.width as f32, src.height as f32);
        for dy in 0..dh {
            let y0 = dy as f32 * sh / dh as f32;
            let y1 = (dy + 1) as f32 * sh / dh as f32;
            for dx in 0..dw {
                let x0 = dx as f32 * sw / dw as f32;
                let x1 = (dx + 1) as f32 * sw / dw as f32;
                let mut acc = [0f32; 4];
                let mut total = 0f32;
                let mut y = y0.floor() as u32;
                while (y as f32) < y1.min(sh) {
                    let wy = ((y + 1) as f32).min(y1) - (y as f32).max(y0);
                    let mut x = x0.floor() as u32;
                    while (x as f32) < x1.min(sw) {
                        let wx = ((x + 1) as f32).min(x1) - (x as f32).max(x0);
                        let w = wx * wy;
                        let i = ((y.min(src.height - 1) * src.width + x.min(src.width - 1)) * 4)
                            as usize;
                        for (k, a) in acc.iter_mut().enumerate() {
                            *a += src.data[i + k] as f32 * w;
                        }
                        total += w;
                        x += 1;
                    }
                    y += 1;
                }
                let o = ((dy * dw + dx) * 4) as usize;
                for (k, a) in acc.iter().enumerate() {
                    out[o + k] = (a / total.max(1e-6)).round().clamp(0.0, 255.0) as u8;
                }
                out[o + 3] = 255;
            }
        }
        VideoFrame::new(dw, dh, out)
    }

    /// Peak signal-to-noise ratio (dB) over RGB.
    fn psnr(a: &VideoFrame, b: &VideoFrame) -> f64 {
        assert_eq!((a.width, a.height), (b.width, b.height));
        let mut se = 0f64;
        let mut n = 0f64;
        for (pa, pb) in a
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.data.as_chunks::<4>().0)
        {
            for k in 0..3 {
                let d = pa[k] as f64 - pb[k] as f64;
                se += d * d;
                n += 1.0;
            }
        }
        if se == 0.0 {
            return f64::INFINITY;
        }
        10.0 * (255.0 * 255.0 / (se / n)).log10()
    }

    /// Global structural similarity over luma.
    fn ssim(a: &VideoFrame, b: &VideoFrame) -> f64 {
        let luma = |f: &VideoFrame| -> Vec<f64> {
            f.data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| 0.299 * p[2] as f64 + 0.587 * p[1] as f64 + 0.114 * p[0] as f64)
                .collect()
        };
        let (x, y) = (luma(a), luma(b));
        let n = x.len() as f64;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / n;
        let (mx, my) = (mean(&x), mean(&y));
        let mut vx = 0.0;
        let mut vy = 0.0;
        let mut cov = 0.0;
        for (a, b) in x.iter().zip(&y) {
            vx += (a - mx) * (a - mx);
            vy += (b - my) * (b - my);
            cov += (a - mx) * (b - my);
        }
        let (vx, vy, cov) = (vx / n, vy / n, cov / n);
        let c1 = (0.01 * 255.0f64).powi(2);
        let c2 = (0.03 * 255.0f64).powi(2);
        ((2.0 * mx * my + c1) * (2.0 * cov + c2)) / ((mx * mx + my * my + c1) * (vx + vy + c2))
    }

    /// The quality gate: a page captured at its displayed size must match the same page captured
    /// large and downscaled, and keep text/UI detail at that size.
    #[test]
    #[ignore = "starts a browser and prints the quality gate; run with --ignored --nocapture"]
    fn probe_auto_size_quality() {
        let _one = SERIAL.lock();
        if find_browser().is_none() {
            eprintln!("no browser; skipping");
            return;
        }
        // A UI-like overlay: text at several sizes, a gradient, a rounded panel and 1px stripes.
        let page = "data:text/html,<html><body style='margin:0;background:%23ffffff;font-family:Segoe UI,Arial,sans-serif'><div style='height:140px;background:linear-gradient(90deg,%23ff0040,%2300a0ff,%23ffee00)'></div><p style='margin:10px;font-size:46px;color:%23123456'>Sharp text 12345 | UI overlay</p><p style='margin:10px;font-size:22px;color:%23333333'>Smaller labels, chat messages and counters</p><div style='margin:10px;width:340px;height:90px;background:rgba(10,200,90,0.45);border-radius:26px;box-shadow:0 4px 18px rgba(0,0,0,0.45)'></div><div style='margin:10px;border:2px solid %23d0d0d0;border-radius:10px;padding:10px'><div style='font-size:20px;color:%23222222'>User123: hello world, this is a chat message</div><div style='font-size:20px;color:%23222222'>Moderator: alert with counters 999</div><div style='font-size:18px;color:%23666666'>A smaller caption line under the chat</div></div></body></html>";
        let mut full = BrowserSource::start(page, 1920, 1080, 30, "", false).expect("start full");
        // The page is static; wait for frames that have actually painted the gradient (not the
        // blank white page before it loads): BGRA, so red is data[2].
        let painted =
            |f: &VideoFrame| f.data.len() >= 4 && f.data[2] as i32 > f.data[0] as i32 + 40;
        let mut f = None;
        for _ in 0..150 {
            std::thread::sleep(Duration::from_millis(100));
            f = f.or_else(|| full.latest_frame().filter(painted));
            if f.is_some() {
                break;
            }
        }
        let f = f.expect("full frame");
        std::thread::sleep(Duration::from_millis(700));
        let f = full.latest_frame().unwrap_or(f);
        assert_eq!((f.width, f.height), (1920, 1080));
        let scaled = downscale_area(&f, 640, 360);

        // Compare 1x (capture exactly the shown size), 1.5x and 2x supersampling against the
        // full-size capture downscaled to the same shown size.
        for factor in [1.0f32, 1.5, 2.0] {
            let cw = ((640.0 * factor).ceil() as u32 + 1) & !1;
            let ch = ((360.0 * factor).ceil() as u32 + 1) & !1;
            let (mut auto, size) =
                BrowserSource::start_auto(page, (1920, 1080), (cw, ch), 30, "", false)
                    .expect("start auto");
            assert_eq!(size.get(), (cw, ch));
            let mut a = None;
            for _ in 0..150 {
                std::thread::sleep(Duration::from_millis(100));
                a = a.or_else(|| auto.latest_frame().filter(painted));
                if a.is_some() {
                    break;
                }
            }
            let first = a.expect("auto frame");
            std::thread::sleep(Duration::from_millis(300));
            let settled = auto.latest_frame().unwrap_or(first);
            let (aw, ah) = (settled.width, settled.height);
            // What the compositor shows: the capture (downscaled to the display if it is larger).
            let shown = if (aw, ah) == (640, 360) {
                settled
            } else {
                downscale_area(&settled, 640, 360)
            };
            let (p, s) = (psnr(&scaled, &shown), ssim(&scaled, &shown));
            eprintln!(
                "auto-size quality at {factor}x: capture {aw}x{ah}, PSNR {p:.2} dB, SSIM {s:.5}"
            );
            if factor >= 2.0 {
                assert!(p >= 45.0, "{factor}x: PSNR {p:.2} dB below 45");
                assert!(s >= 0.99, "{factor}x: SSIM {s:.5} below 0.99");
            }
        }
    }
}
