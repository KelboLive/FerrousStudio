//! Wraps the GPU encoder's compressed frames in a minimal container with exact timestamps before they
//! go to FFmpeg: MPEG-TS for H.264/HEVC, IVF for AV1.
//!
//! A bare elementary stream has no timestamps, and recent FFmpeg schedules its inputs by timestamp:
//! with none on the video it stopped reading the audio input after about a second, so recordings had
//! no sound. With these containers every frame carries `n / fps`, exactly as the raw-frame path does.

/// Which container, from the encoder's elementary-stream format name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EsKind {
    H264,
    Hevc,
    Av1,
}

impl EsKind {
    /// The `EsKind` for an FFmpeg format name, if known.
    pub fn from_format(f: &str) -> Option<Self> {
        match f {
            "h264" => Some(Self::H264),
            "hevc" => Some(Self::Hevc),
            "obu" | "av1" => Some(Self::Av1),
            _ => None,
        }
    }

    /// The FFmpeg input format for what [`EsMux`] writes.
    pub fn ffmpeg_format(self) -> &'static str {
        match self {
            Self::H264 | Self::Hevc => "mpegts",
            Self::Av1 => "ivf",
        }
    }
}

const TS: usize = 188;
const PID_PMT: u16 = 0x1000;
const PID_VIDEO: u16 = 0x100;

/// Turns compressed frames (one access unit each, in order, one per 1/fps) into a byte stream.
pub struct EsMux {
    kind: EsKind,
    fps: u32,
    size: (u32, u32),
    frame: u64,
    cc_video: u8,
    cc_pat: u8,
    cc_pmt: u8,
}

impl EsMux {
    /// Creates a muxer for `kind` at `fps` and `size`.
    pub fn new(kind: EsKind, fps: u32, size: (u32, u32)) -> Self {
        Self {
            kind,
            fps: fps.max(1),
            size,
            frame: 0,
            cc_video: 0,
            cc_pat: 0,
            cc_pmt: 0,
        }
    }

    /// Appends the next frame (in decode order) to `out`. `pts`/`dts` count frames from the first;
    /// with B-frames `dts` trails `pts` and may start negative.
    pub fn frame(&mut self, data: &[u8], pts: u64, dts: i64, keyframe: bool, out: &mut Vec<u8>) {
        match self.kind {
            EsKind::Av1 => self.ivf(data, pts, out),
            EsKind::H264 | EsKind::Hevc => self.ts(data, pts, dts, keyframe, out),
        }
        self.frame += 1;
    }

    /// For streams without B-frames: frames in order, every one a display frame.
    pub fn next(&mut self, data: &[u8], keyframe: bool, out: &mut Vec<u8>) {
        let n = self.frame;
        self.frame(data, n, n as i64, keyframe, out);
    }

    fn ivf(&mut self, data: &[u8], pts: u64, out: &mut Vec<u8>) {
        if self.frame == 0 {
            out.extend_from_slice(b"DKIF");
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&32u16.to_le_bytes());
            out.extend_from_slice(b"AV01");
            out.extend_from_slice(&(self.size.0.min(65535) as u16).to_le_bytes());
            out.extend_from_slice(&(self.size.1.min(65535) as u16).to_le_bytes());
            out.extend_from_slice(&self.fps.to_le_bytes()); // time base denominator
            out.extend_from_slice(&1u32.to_le_bytes()); // numerator
            out.extend_from_slice(&0u32.to_le_bytes()); // frame count (unknown)
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&pts.to_le_bytes());
        out.extend_from_slice(data);
    }

    fn ts(&mut self, data: &[u8], pts: u64, dts: i64, keyframe: bool, out: &mut Vec<u8>) {
        // Tables at the start and twice a second, so a reader always finds them quickly.
        if self.frame.is_multiple_of(u64::from(self.fps.div_ceil(2))) {
            self.tables(out);
        }
        // 90 kHz clock. The presentation time is exact: the first frame is 0, so a muxer with another
        // input (the PCM audio, whose first timestamp is 0) starts video and audio together. Offsetting
        // it instead — as this did, by 45 000 (0.5 s) — left every recording's video half a second
        // behind its audio, because FFmpeg subtracts the *global* start time and 0 is the audio's.
        //
        // Only the decode time can be negative (B-frames reorder: `dts = collected - delay`), so only
        // it is clamped: at 0, and never past `pts`. The clamp repeats dts 0 for the first `delay`
        // pictures, which every decoder accepts (the existing B-frame round-trip test is the gate);
        // the alternative — offsetting both — is the bug this fixes.
        let fps = i64::from(self.fps);
        let to90 = |n: i64| (n * 90_000 / fps).max(0) as u64;
        let pts90 = to90(pts as i64);
        let dts90 = to90(dts.min(pts as i64)).min(pts90);
        let (pts, dts) = (pts90, dts90);
        // O3: the PES header is a stack array (at most 19 bytes) and **the payload is not copied
        // here**. The 188-byte chunker reads `[header][payload]` from two slices with one offset
        // (`copy_at`), so the encoder's bytes - an immutable `Arc<[u8]>`, O2 - are read straight into
        // the TS packets. What remains is the packetisation itself: each 188-byte packet is built on
        // the stack (TS header + adaptation field + a slice of the payload) and appended to `out`.
        // Nothing on this path allocates, per packet or per frame.
        let mut hdr = [0u8; 19];
        hdr[..6].copy_from_slice(&[0, 0, 1, 0xE0, 0, 0]); // video stream, unbounded length
        let hdr_len = if dts == pts {
            hdr[6..9].copy_from_slice(&[0x80, 0x80, 5]);
            hdr[9..14].copy_from_slice(&pts_bytes(0x2, pts));
            14
        } else {
            hdr[6..9].copy_from_slice(&[0x80, 0xC0, 10]);
            hdr[9..14].copy_from_slice(&pts_bytes(0x3, pts));
            hdr[14..19].copy_from_slice(&pts_bytes(0x1, dts));
            19
        };
        let header = &hdr[..hdr_len];
        let total = hdr_len + data.len();
        let mut consumed = 0usize;
        let mut first = true;
        while consumed < total {
            let mut pkt = [0xFFu8; TS];
            pkt[0] = 0x47;
            pkt[1] = (if first { 0x40 } else { 0 }) | ((PID_VIDEO >> 8) as u8 & 0x1F);
            pkt[2] = PID_VIDEO as u8;
            // Adaptation field: the PCR on a PES start, stuffing when the payload doesn't fill it.
            // O3: a stack buffer and a length.
            let mut af = [0u8; TS];
            let mut af_len = 0usize;
            if first {
                // PCR, and the random-access flag on keyframes (where a receiver can start).
                af[0] = if keyframe { 0x50 } else { 0x10 };
                af[1..7].copy_from_slice(&pcr_bytes(dts.saturating_sub(90_000 / 20)));
                af_len = 7;
            }
            let remaining = total - consumed;
            let room = TS - 4 - if af_len == 0 { 0 } else { 1 + af_len };
            if remaining < room {
                let need = room - remaining;
                if af_len == 0 {
                    // An adaptation field of length L takes L+1 bytes.
                    if need == 1 {
                        // Length 0: just the length byte.
                        pkt[3] = 0x30 | (self.cc_video & 0x0F);
                        pkt[4] = 0;
                        copy_at(header, data, consumed, &mut pkt[5..5 + remaining]);
                        out.extend_from_slice(&pkt);
                        self.cc_video = self.cc_video.wrapping_add(1);
                        break;
                    }
                    af[0] = 0x00;
                    af[1..need - 1].fill(0xFF);
                    af_len = need - 1;
                } else {
                    af[af_len..af_len + need].fill(0xFF);
                    af_len += need;
                }
            }
            let payload_at = if af_len == 0 {
                pkt[3] = 0x10 | (self.cc_video & 0x0F);
                4
            } else {
                pkt[3] = 0x30 | (self.cc_video & 0x0F);
                pkt[4] = af_len as u8;
                pkt[5..5 + af_len].copy_from_slice(&af[..af_len]);
                5 + af_len
            };
            let n = (TS - payload_at).min(remaining);
            copy_at(header, data, consumed, &mut pkt[payload_at..payload_at + n]);
            consumed += n;
            out.extend_from_slice(&pkt);
            self.cc_video = self.cc_video.wrapping_add(1);
            first = false;
        }
    }

    fn tables(&mut self, out: &mut Vec<u8>) {
        // PAT: program 1 -> PMT.
        let mut pat = vec![
            0x00,
            0xB0,
            0,
            0x00,
            0x01,
            0xC1,
            0x00,
            0x00,
            0x00,
            0x01,
            0xE0 | (PID_PMT >> 8) as u8,
            PID_PMT as u8,
        ];
        finish_section(&mut pat);
        section_packet(0, &mut self.cc_pat, &pat, out);
        // PMT: one video stream, which also carries the PCR.
        let stream_type = if self.kind == EsKind::Hevc {
            0x24
        } else {
            0x1B
        };
        let mut pmt = vec![
            0x02,
            0xB0,
            0,
            0x00,
            0x01,
            0xC1,
            0x00,
            0x00,
            0xE0 | (PID_VIDEO >> 8) as u8,
            PID_VIDEO as u8,
            0xF0,
            0x00,
            stream_type,
            0xE0 | (PID_VIDEO >> 8) as u8,
            PID_VIDEO as u8,
            0xF0,
            0x00,
        ];
        finish_section(&mut pmt);
        section_packet(PID_PMT, &mut self.cc_pmt, &pmt, out);
    }
}

/// Copies `dst.len()` bytes starting at `at` from the concatenation `[a][b]` - the PES header and the
/// encoder's payload (O3). It lets the TS packetiser read the two without joining them, so the
/// payload is never copied just to prepend a header.
fn copy_at(a: &[u8], b: &[u8], at: usize, dst: &mut [u8]) {
    let n = dst.len();
    let mut done = 0;
    if at < a.len() {
        let take = (a.len() - at).min(n);
        dst[..take].copy_from_slice(&a[at..at + take]);
        done = take;
    }
    if done < n {
        let start = at.saturating_sub(a.len());
        dst[done..].copy_from_slice(&b[start..start + (n - done)]);
    }
}

fn pts_bytes(prefix: u8, pts: u64) -> [u8; 5] {
    let p = pts & 0x1_FFFF_FFFF;
    [
        (prefix << 4) | (((p >> 30) as u8 & 0x07) << 1) | 1,
        (p >> 22) as u8,
        (((p >> 15) as u8 & 0x7F) << 1) | 1,
        (p >> 7) as u8,
        ((p as u8 & 0x7F) << 1) | 1,
    ]
}

fn pcr_bytes(base: u64) -> [u8; 6] {
    let b = base & 0x1_FFFF_FFFF;
    [
        (b >> 25) as u8,
        (b >> 17) as u8,
        (b >> 9) as u8,
        (b >> 1) as u8,
        ((b as u8 & 1) << 7) | 0x7E,
        0,
    ]
}

/// Fills in the section length and appends the CRC.
fn finish_section(s: &mut Vec<u8>) {
    let len = s.len() - 3 + 4;
    s[1] = 0xB0 | ((len >> 8) as u8 & 0x0F);
    s[2] = len as u8;
    let crc = crc32_mpeg2(s);
    s.extend_from_slice(&crc.to_be_bytes());
}

fn section_packet(pid: u16, cc: &mut u8, section: &[u8], out: &mut Vec<u8>) {
    let mut pkt = [0xFFu8; TS];
    pkt[0] = 0x47;
    pkt[1] = 0x40 | ((pid >> 8) as u8 & 0x1F);
    pkt[2] = pid as u8;
    pkt[3] = 0x10 | (*cc & 0x0F);
    pkt[4] = 0; // pointer field
    pkt[5..5 + section.len()].copy_from_slice(section);
    out.extend_from_slice(&pkt);
    *cc = cc.wrapping_add(1);
}

fn crc32_mpeg2(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_standard_check_value() {
        assert_eq!(crc32_mpeg2(b"123456789"), 0x0376_E6E7);
    }

    #[test]
    fn every_ts_packet_is_188_bytes_with_sync() {
        let mut m = EsMux::new(EsKind::Hevc, 60, (1920, 1080));
        let mut out = Vec::new();
        for n in [1usize, 2, 183, 184, 185, 1000, 50_000] {
            m.next(&vec![7u8; n], false, &mut out);
        }
        assert_eq!(out.len() % TS, 0);
        assert!(out.chunks(TS).all(|p| p[0] == 0x47));
    }

    /// O2: the encoder now hands the muxer an `Arc<[u8]>` instead of a `Vec`. The framing must not
    /// notice: the same payload, timestamps and keyframe flag produce byte-identical output.
    #[test]
    fn a_shared_payload_frames_exactly_like_an_owned_one() {
        let payload = vec![0x5au8; 997];
        let shared: std::sync::Arc<[u8]> = std::sync::Arc::from(payload.as_slice());
        for (pts, dts, keyframe) in [(0u64, 0i64, true), (1, -1, false), (2, 0, false)] {
            let mut owned_mux = EsMux::new(EsKind::H264, 60, (1920, 1080));
            let mut shared_mux = EsMux::new(EsKind::H264, 60, (1920, 1080));
            let mut owned_out = Vec::new();
            let mut shared_out = Vec::new();
            owned_mux.frame(&payload, pts, dts, keyframe, &mut owned_out);
            shared_mux.frame(&shared, pts, dts, keyframe, &mut shared_out);
            assert_eq!(owned_out, shared_out, "pts {pts}");
            assert!(!owned_out.is_empty());
        }
    }

    /// The 33-bit timestamp field [`pts_bytes`] writes.
    fn decode33(b: &[u8]) -> u64 {
        ((u64::from(b[0] >> 1) & 0x07) << 30)
            | (u64::from(b[1]) << 22)
            | ((u64::from(b[2]) >> 1) << 15)
            | (u64::from(b[3]) << 7)
            | (u64::from(b[4]) >> 1)
    }

    /// PTS and (when the PES carries one) DTS of the first video PES in a TS buffer.
    fn first_pes_times(ts: &[u8]) -> (u64, Option<u64>) {
        for pkt in ts.chunks(TS) {
            if pkt.len() != TS || pkt[0] != 0x47 {
                continue;
            }
            let pid = (u16::from(pkt[1] & 0x1F) << 8) | u16::from(pkt[2]);
            if pid != PID_VIDEO || pkt[1] & 0x40 == 0 {
                continue;
            }
            let mut at = 4;
            if pkt[3] & 0x20 != 0 {
                at = 5 + usize::from(pkt[4]);
            }
            assert_eq!(
                &pkt[at..at + 4],
                &[0, 0, 1, 0xE0],
                "a video PES must start here"
            );
            let flags = pkt[at + 7];
            let pts = decode33(&pkt[at + 9..at + 14]);
            let dts = (flags & 0xC0 == 0xC0).then(|| decode33(&pkt[at + 14..at + 19]));
            return (pts, dts);
        }
        panic!("no video PES in {} bytes", ts.len());
    }

    /// One picture through a fresh muxer, at `pts`/`dts` in frames: what the container carries.
    fn one_picture(kind: EsKind, fps: u32, pts: u64, dts: i64) -> Vec<u8> {
        let mut m = EsMux::new(kind, fps, (320, 180));
        let mut out = Vec::new();
        m.frame(&[9u8; 64], pts, dts, pts == 0, &mut out);
        out
    }

    /// E1: the presentation time is exact, so the first picture presents at 0 in every container the
    /// muxer writes (TS for a file or a live H.264/HEVC output, IVF for AV1). Only the decode time is
    /// clamped, because it is the only one that can be negative.
    #[test]
    fn the_first_picture_presents_at_zero_in_every_container() {
        for kind in [EsKind::H264, EsKind::Hevc] {
            let (pts, _) = first_pes_times(&one_picture(kind, 30, 0, -2));
            assert_eq!(pts, 0, "{kind:?}: the first picture must present at 0");
            // A 0.5 s offset (the old 45_000) is the regression this test exists for.
            assert_ne!(
                pts, 45_000,
                "{kind:?}: the presentation time must not be offset"
            );
        }
        // AV1 goes to IVF, whose frame header carries the timestamp directly.
        let ivf = one_picture(EsKind::Av1, 30, 0, -2);
        assert_eq!(&ivf[..4], b"DKIF");
        let pts = u64::from_le_bytes(ivf[36..44].try_into().unwrap());
        assert_eq!(pts, 0, "AV1/IVF: the first picture must present at 0");
    }

    /// E1: with B-frames (`dts` trails `pts` and starts negative) the presentation time is still exact
    /// and the decode time is clamped, never negative, never after `pts` and never going backwards.
    #[test]
    fn b_frames_keep_an_exact_pts_and_a_clamped_dts() {
        // Display order 0,3,1,2,6,5,4,... in decode order, 2 B-frames (dts = collected - 2).
        let decode = [
            (0u64, -2i64),
            (3, -1),
            (1, 0),
            (2, 1),
            (4, 2),
            (7, 3),
            (5, 4),
            (6, 5),
        ];
        let mut last_dts = 0u64;
        for (i, &(pts, dts)) in decode.iter().enumerate() {
            let (p, d) = first_pes_times(&one_picture(EsKind::H264, 60, pts, dts));
            assert_eq!(p, pts * 90_000 / 60, "picture {i}: the pts must be exact");
            let d = d.unwrap_or(p);
            assert!(d <= p, "picture {i}: dts {d} later than pts {p}");
            assert!(
                d >= last_dts,
                "picture {i}: dts went backwards ({last_dts} -> {d})"
            );
            last_dts = d;
        }
        let (_, first_dts) = first_pes_times(&one_picture(EsKind::Hevc, 60, 0, -2));
        assert_eq!(
            first_dts.unwrap_or(0),
            0,
            "the decode time of picture 0 is clamped at 0"
        );
    }

    /// B-frames: real x264 output with 2 B-frames, its decode-order packets given the encoder's own
    /// pts/dts, must come back from FFmpeg with every frame, in display order, at the right time.
    #[test]
    fn b_frames_keep_their_timing() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("esmux-b-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (es, mkv) = (dir.join("v.h264"), dir.join("ref.ts"));
        // Plain names, run inside the folder: a Windows path's `:` and `\` mean something else in a tee list.
        let tee = "[f=h264]v.h264|[f=mpegts]ref.ts";
        let ok = Command::new("ffmpeg")
            .current_dir(&dir)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=2",
                "-c:v",
                "libx264",
                "-bf",
                "2",
                "-x264-params",
                "aud=1",
                "-map",
                "0",
                "-f",
                "tee",
                tee,
            ])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("skipping: no ffmpeg/libx264");
            return;
        }
        // The encoder's timestamps, per packet in decode order.
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "packet=pts_time,dts_time,flags",
                "-of",
                "csv=p=0",
            ])
            .arg(&mkv)
            .output()
            .unwrap();
        let times: Vec<(f64, f64, bool)> = String::from_utf8_lossy(&probe.stdout)
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(',').collect();
                Some((
                    f.first()?.parse().ok()?,
                    f.get(1)?.parse().ok()?,
                    f.get(2)?.contains('K'),
                ))
            })
            .collect();
        let data = std::fs::read(&es).unwrap();
        let mut starts = Vec::new();
        for i in 0..data.len().saturating_sub(4) {
            if data[i..i + 3] == [0, 0, 1] && data[i + 3] & 0x1F == 9 {
                starts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
            }
        }
        starts.push(data.len());
        assert_eq!(starts.len() - 1, times.len(), "access units vs packets");
        let base = times.iter().map(|t| t.0).fold(f64::MAX, f64::min);
        let mut m = EsMux::new(EsKind::H264, 30, (320, 180));
        let mut out = Vec::new();
        for (w, &(pts, dts, key)) in starts.windows(2).zip(&times) {
            let p = ((pts - base) * 30.0).round() as u64;
            let d = ((dts - base) * 30.0).round() as i64;
            m.frame(&data[w[0]..w[1]], p, d, key, &mut out);
        }
        let ts = dir.join("v.ts");
        std::fs::write(&ts, &out).unwrap();
        let mux = dir.join("out.mkv");
        let st = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "mpegts",
                "-i",
            ])
            .arg(&ts)
            .args(["-c", "copy"])
            .arg(&mux)
            .status()
            .unwrap();
        assert!(st.success());
        // Decoding gives every frame once, at 1/30 s steps from 0.
        let frames = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "frame=pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(&mux)
            .output()
            .unwrap();
        let t: Vec<f64> = String::from_utf8_lossy(&frames.stdout)
            .lines()
            .filter_map(|l| l.split(',').next()?.trim().parse().ok())
            .collect();
        assert_eq!(t.len(), 60, "decoded frames");
        for (i, w) in t.windows(2).enumerate() {
            assert!(
                (w[1] - w[0] - 1.0 / 30.0).abs() < 0.002,
                "frame {i}: {} -> {}",
                w[0],
                w[1]
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Muxes real encoder output through FFmpeg and checks frame count and duration (skipped when
    /// FFmpeg or the encoders aren't installed).
    #[test]
    fn ffmpeg_reads_exact_timing() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("esmux-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        for (kind, enc, params, aud) in [
            (EsKind::H264, "libx264", "-x264-params", "aud=1"),
            (EsKind::Hevc, "libx265", "-x265-params", "aud=1:log-level=0"),
        ] {
            let es = dir.join("v.es");
            let ok = Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=320x180:r=30:d=2",
                    "-c:v",
                    enc,
                    "-bf",
                    "0",
                    params,
                    aud,
                    "-f",
                    if kind == EsKind::H264 { "h264" } else { "hevc" },
                ])
                .arg(&es)
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                eprintln!("skipping {kind:?}: no ffmpeg/{enc}");
                continue;
            }
            let data = std::fs::read(&es).unwrap();
            let aud_type = if kind == EsKind::H264 { 9 } else { 35 };
            let mut starts = Vec::new();
            for i in 0..data.len().saturating_sub(4) {
                if data[i..i + 3] == [0, 0, 1] {
                    let t = if kind == EsKind::H264 {
                        data[i + 3] & 0x1F
                    } else {
                        (data[i + 3] >> 1) & 0x3F
                    };
                    if t == aud_type {
                        starts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
                    }
                }
            }
            starts.push(data.len());
            let mut m = EsMux::new(kind, 30, (320, 180));
            let mut out = Vec::new();
            for (k, w) in starts.windows(2).enumerate() {
                m.next(&data[w[0]..w[1]], k == 0, &mut out);
            }
            let ts = dir.join("v.ts");
            std::fs::write(&ts, &out).unwrap();
            let mkv = dir.join("v.mkv");
            let st = Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "mpegts",
                    "-i",
                ])
                .arg(&ts)
                .args(["-c", "copy"])
                .arg(&mkv)
                .status()
                .unwrap();
            assert!(st.success(), "{kind:?}: ffmpeg couldn't read the stream");
            let probe = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-count_packets",
                    "-show_entries",
                    "stream=nb_read_packets:format=duration",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&mkv)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&probe.stdout);
            assert!(
                text.contains("60"),
                "{kind:?}: expected 60 frames, got {text}"
            );
            let dur: f64 = text.lines().last().unwrap().trim().parse().unwrap();
            assert!((dur - 2.0).abs() < 0.05, "{kind:?}: duration {dur}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// E1's regression gate, end to end: the muxed video and the PCM audio (which starts at 0, exactly
    /// like the engine's `-f f32le … tcp://…` input) must start together, in a file container and in a
    /// live one. Before the fix the video was 0.5 s late and this read `video 0.500 / audio 0.000`.
    #[test]
    fn video_and_audio_start_together_in_a_file_and_in_a_stream() {
        use std::process::{Command, Stdio};
        let dir = std::env::temp_dir().join(format!("esmux-start-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let (es, ts) = (dir.join("v.h264"), dir.join("v.ts"));
        let made = Command::new("ffmpeg")
            .current_dir(&dir)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=1",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-x264-params",
                "aud=1",
                "-f",
                "h264",
                "v.h264",
            ])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let made = made
            && Command::new("ffmpeg")
                .current_dir(&dir)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:duration=1",
                    "-ac",
                    "2",
                    "-f",
                    "f32le",
                    "a.pcm",
                ])
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
        if !made {
            eprintln!("skipping: no ffmpeg/libx264");
            return;
        }
        // Wrap the encoder's own access units in the ES container exactly as the engine does.
        let data = std::fs::read(&es).unwrap();
        let mut starts = Vec::new();
        for i in 0..data.len().saturating_sub(4) {
            if data[i..i + 3] == [0, 0, 1] && data[i + 3] & 0x1F == 9 {
                starts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
            }
        }
        starts.push(data.len());
        assert!(starts.len() > 2, "no access units found");
        let mut m = EsMux::new(EsKind::H264, 30, (320, 180));
        let mut out = Vec::new();
        for w in starts.windows(2) {
            m.next(&data[w[0]..w[1]], false, &mut out);
        }
        std::fs::write(&ts, &out).unwrap();

        // The engine's two inputs: the wrapped video and a raw PCM stream, video copied not re-encoded.
        let starts_at = |ext: &str, muxer: &str| -> (f64, f64) {
            let file = dir.join(format!("out.{ext}"));
            let ok = Command::new("ffmpeg")
                .current_dir(&dir)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "mpegts",
                    "-i",
                    "v.ts",
                ])
                .args(["-f", "f32le", "-ar", "48000", "-ac", "2", "-i", "a.pcm"])
                .args([
                    "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-c:a", "aac", "-f", muxer,
                ])
                .arg(file.file_name().unwrap())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "{ext}: the muxer could not write the file");
            let probe = Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_type,start_time",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&file)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&probe.stdout);
            let start = |kind: &str| -> f64 {
                text.lines()
                    .find(|l| l.starts_with(kind))
                    .and_then(|l| l.split(',').nth(1))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or_else(|| panic!("{ext}: no {kind} start time in {text}"))
            };
            (start("video"), start("audio"))
        };
        for (ext, muxer) in [("mkv", "matroska"), ("flv", "flv")] {
            let (video, audio) = starts_at(ext, muxer);
            assert!(
                video.abs() < 0.05,
                "{ext}: video starts at {video}, not 0 (the 0.5 s offset is back)"
            );
            assert!(audio.abs() < 0.05, "{ext}: audio starts at {audio}, not 0");
            assert!(
                (video - audio).abs() < 0.05,
                "{ext}: video {video} and audio {audio} no longer start together"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The pre-O3 `ts`, kept verbatim as the byte-for-byte oracle: it allocates a `pes` per packet
    /// and an `af` `Vec` per TS packet. Do not "tidy" it - it is the old implementation.
    fn ts_legacy(
        m: &mut EsMux,
        data: &[u8],
        pts: u64,
        dts: i64,
        keyframe: bool,
        out: &mut Vec<u8>,
    ) {
        if m.frame.is_multiple_of(u64::from(m.fps.div_ceil(2))) {
            m.tables(out);
        }
        let fps = i64::from(m.fps);
        let to90 = |n: i64| (n * 90_000 / fps).max(0) as u64;
        let pts90 = to90(pts as i64);
        let dts90 = to90(dts.min(pts as i64)).min(pts90);
        let (pts, dts) = (pts90, dts90);
        let mut pes = Vec::with_capacity(data.len() + 19);
        pes.extend_from_slice(&[0, 0, 1, 0xE0, 0, 0]);
        if dts == pts {
            pes.extend_from_slice(&[0x80, 0x80, 5]);
            pes.extend_from_slice(&pts_bytes(0x2, pts));
        } else {
            pes.extend_from_slice(&[0x80, 0xC0, 10]);
            pes.extend_from_slice(&pts_bytes(0x3, pts));
            pes.extend_from_slice(&pts_bytes(0x1, dts));
        }
        pes.extend_from_slice(data);

        let mut rest: &[u8] = &pes;
        let mut first = true;
        while !rest.is_empty() {
            let mut pkt = [0xFFu8; TS];
            pkt[0] = 0x47;
            pkt[1] = (if first { 0x40 } else { 0 }) | ((PID_VIDEO >> 8) as u8 & 0x1F);
            pkt[2] = PID_VIDEO as u8;
            let mut af: Vec<u8> = Vec::new();
            if first {
                af.push(if keyframe { 0x50 } else { 0x10 });
                af.extend_from_slice(&pcr_bytes(dts.saturating_sub(90_000 / 20)));
            }
            let room = |af: &Vec<u8>| TS - 4 - if af.is_empty() { 0 } else { 1 + af.len() };
            if rest.len() < room(&af) {
                let need = room(&af) - rest.len();
                if af.is_empty() {
                    if need == 1 {
                        pkt[3] = 0x30 | (m.cc_video & 0x0F);
                        pkt[4] = 0;
                        pkt[5..5 + rest.len()].copy_from_slice(rest);
                        out.extend_from_slice(&pkt);
                        m.cc_video = m.cc_video.wrapping_add(1);
                        break;
                    }
                    af.push(0x00);
                    af.extend(std::iter::repeat_n(0xFF, need - 2));
                } else {
                    af.extend(std::iter::repeat_n(0xFF, need));
                }
            }
            let payload_at = if af.is_empty() {
                pkt[3] = 0x10 | (m.cc_video & 0x0F);
                4
            } else {
                pkt[3] = 0x30 | (m.cc_video & 0x0F);
                pkt[4] = af.len() as u8;
                pkt[5..5 + af.len()].copy_from_slice(&af);
                5 + af.len()
            };
            let n = (TS - payload_at).min(rest.len());
            pkt[payload_at..payload_at + n].copy_from_slice(&rest[..n]);
            rest = &rest[n..];
            out.extend_from_slice(&pkt);
            m.cc_video = m.cc_video.wrapping_add(1);
            first = false;
        }
    }

    /// O3 parity: the two-slice implementation and the allocating one must produce identical bytes for
    /// every shape that matters - sizes that fill a TS packet exactly and one byte either side, PES
    /// headers with and without a DTS (B-frames), keyframes, and enough frames to cross the PSI
    /// re-emission cadence (fps/2 = 30).
    #[test]
    fn the_two_slice_muxer_writes_the_same_bytes_as_the_allocating_one() {
        for kind in [EsKind::H264, EsKind::Hevc] {
            for size in [0usize, 1, 183, 184, 185, 1000, 12_500, 50_000] {
                let payload = vec![0x5au8; size];
                let mut scratch = EsMux::new(kind, 60, (1920, 1080));
                let mut legacy = EsMux::new(kind, 60, (1920, 1080));
                let mut got = Vec::new();
                let mut want = Vec::new();
                for n in 0..40u64 {
                    let key = n.is_multiple_of(10);
                    scratch.frame(&payload, n, n as i64 - 2, key, &mut got);
                    ts_legacy(&mut legacy, &payload, n, n as i64 - 2, key, &mut want);
                    legacy.frame += 1;
                }
                assert_eq!(got, want, "{kind:?} with {size}-byte packets");
            }
        }
    }

    /// O3: the chunker reads `[header][payload]` from two slices; this is the offset arithmetic that
    /// makes it exact at the header/payload boundary.
    #[test]
    fn copy_at_walks_the_header_then_the_payload() {
        let header = b"HDR";
        let payload = b"payload";
        let mut dst = [0u8; 5];
        copy_at(header, payload, 0, &mut dst);
        assert_eq!(&dst, b"HDRpa");
        copy_at(header, payload, 1, &mut dst);
        assert_eq!(&dst, b"DRpay");
        copy_at(header, payload, 3, &mut dst);
        assert_eq!(&dst, b"paylo");
        let empty: &[u8] = &[];
        copy_at(empty, payload, 2, &mut dst);
        assert_eq!(&dst, b"yload");
    }

    /// A timing report, not an assertion: the dev profile is `[optimized + debuginfo]`, so these are
    /// usable numbers for the muxer thread on this box. Run with
    /// `cargo test -p ferrous-output --lib o3_muxer_cost -- --ignored --nocapture --test-threads=1`.
    #[test]
    #[ignore = "timing report; run with --ignored --nocapture --test-threads=1"]
    fn o3_muxer_cost() {
        use std::time::Instant;
        for (label, size, count) in [
            ("1080p60 6 Mbps (12.5 KB/packet)", 12_500usize, 2_000usize),
            ("JPEG-class (200 KB/packet)", 200_000usize, 1_000usize),
        ] {
            let payload = vec![0x5au8; size];
            let mut scratch = EsMux::new(EsKind::H264, 60, (1920, 1080));
            let mut legacy = EsMux::new(EsKind::H264, 60, (1920, 1080));
            let mut buf = Vec::new();
            // Warm both: scratch growth and the PSI tables.
            scratch.frame(&payload, 0, 0, true, &mut buf);
            ts_legacy(&mut legacy, &payload, 0, 0, true, &mut buf);
            legacy.frame += 1;

            let started = Instant::now();
            for n in 1..=count as u64 {
                buf.clear();
                scratch.frame(&payload, n, n as i64, false, &mut buf);
            }
            let scratch_us = started.elapsed().as_secs_f64() * 1e6 / count as f64;

            let started = Instant::now();
            for n in 1..=count as u64 {
                buf.clear();
                ts_legacy(&mut legacy, &payload, n, n as i64, false, &mut buf);
                legacy.frame += 1;
            }
            let legacy_us = started.elapsed().as_secs_f64() * 1e6 / count as f64;

            println!(
                "{label}: {scratch_us:.2} us/packet two-slice, {legacy_us:.2} us/packet \
                 allocating; saved {:.2} us/packet ({:.3} ms/s at 60 fps)",
                legacy_us - scratch_us,
                (legacy_us - scratch_us) * 60.0 / 1000.0
            );
        }
    }
}
