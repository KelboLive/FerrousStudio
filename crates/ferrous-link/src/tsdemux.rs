//! A small MPEG-TS demuxer for Ferrous Link's hardware stream: pulls the video elementary stream
//! (H.264 or HEVC, Annex B) out of the transport packets so it can be handed to a decoder inside
//! this process instead of to a separate FFmpeg process.
//!
//! Link's own sender is the only producer (FFmpeg's `mpegts` muxer, one video stream, no B-frames),
//! but the input comes off the network, so nothing here trusts the bytes: damaged packets are skipped,
//! a lost sync is found again, and sizes are bounded.

const PACKET: usize = 188;
/// A picture bigger than this is not a picture (it would be a hostile stream growing the buffer).
const MAX_ACCESS_UNIT: usize = 32 << 20;

/// Hardware video codec carried in the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
}

/// One compressed picture (an access unit), Annex B, as the muxer carried it.
#[derive(Debug)]
pub struct AccessUnit {
    pub codec: VideoCodec,
    pub data: Vec<u8>,
}

/// MPEG-TS demultiplexer: bytes in, access units out.
#[derive(Default)]
pub struct Demuxer {
    /// Bytes received that don't yet make a whole packet.
    pending: Vec<u8>,
    pmt_pid: Option<u16>,
    video: Option<(u16, VideoCodec)>,
    /// The picture being collected, with the continuity counter last seen.
    pes: Vec<u8>,
    last_cc: Option<u8>,
    /// The picture being collected is damaged (a packet went missing); it is dropped, not decoded.
    damaged: bool,
    started: bool,
}

impl Demuxer {
    /// Creates an empty demultiplexer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds bytes from the network; each finished picture is passed to `out`.
    pub fn push(&mut self, bytes: &[u8], out: &mut dyn FnMut(AccessUnit)) {
        self.pending.extend_from_slice(bytes);
        let mut at = 0;
        while self.pending.len() - at >= PACKET {
            if self.pending[at] != 0x47 {
                // Lost sync: find the next place where several packets in a row start with the sync byte.
                match find_sync(&self.pending[at..]) {
                    Some(skip) => at += skip,
                    None => {
                        // Keep a tail that might be the start of a packet.
                        at = self.pending.len().saturating_sub(PACKET - 1);
                        break;
                    }
                }
                if self.pending.len() - at < PACKET {
                    break;
                }
            }
            let mut packet = [0u8; PACKET];
            packet.copy_from_slice(&self.pending[at..at + PACKET]);
            at += PACKET;
            self.packet(&packet, out);
        }
        self.pending.drain(..at);
    }

    fn packet(&mut self, p: &[u8; PACKET], out: &mut dyn FnMut(AccessUnit)) {
        let error = p[1] & 0x80 != 0;
        let pusi = p[1] & 0x40 != 0;
        let pid = (u16::from(p[1] & 0x1f) << 8) | u16::from(p[2]);
        let afc = (p[3] >> 4) & 3;
        let cc = p[3] & 0xf;
        let mut at = 4;
        let mut has_pcr = false;
        if afc & 2 != 0 {
            let len = usize::from(p[4]);
            if len > 0 {
                has_pcr = p[5] & 0x10 != 0;
            }
            at = 5 + len;
        }
        if afc & 1 == 0 || at >= PACKET {
            return;
        }
        let payload = &p[at..];
        if pid == 0 {
            if !error {
                self.pat(payload, pusi);
            }
            return;
        }
        if Some(pid) == self.pmt_pid {
            if !error {
                self.pmt(payload, pusi);
            }
            return;
        }
        let Some((vpid, codec)) = self.video else {
            return;
        };
        if pid != vpid {
            return;
        }
        if error {
            self.damaged = true;
        }
        if let Some(prev) = self.last_cc {
            if cc != (prev + 1) & 0xf {
                // A packet was lost in transit (TCP never loses one, but a damaged stream can).
                self.damaged = true;
            }
        }
        self.last_cc = Some(cc);
        if pusi {
            self.finish(codec, out);
            self.started = true;
            self.damaged = error;
            match pes_payload(payload) {
                Some(es) => self.pes.extend_from_slice(es),
                None => self.damaged = true,
            }
        } else if self.started {
            self.pes.extend_from_slice(payload);
        }
        if self.pes.len() > MAX_ACCESS_UNIT {
            self.pes.clear();
            self.started = false;
        }
        // The muxer pads the last packet of a picture, so a short packet (one carrying no clock) ends it;
        // handing it on now saves waiting a whole frame for the next picture to start.
        if self.started && payload.len() < PACKET - 4 && !has_pcr {
            self.finish(codec, out);
            self.started = false;
        }
    }

    fn finish(&mut self, codec: VideoCodec, out: &mut dyn FnMut(AccessUnit)) {
        let data = std::mem::take(&mut self.pes);
        if self.started && !self.damaged && !data.is_empty() {
            out(AccessUnit { codec, data });
        }
        self.started = false;
    }

    fn pat(&mut self, payload: &[u8], pusi: bool) {
        let Some(sec) = section(payload, pusi) else {
            return;
        };
        // table_id 0, then 5 bytes of header after the length field; programs follow, 4 bytes each.
        if sec.len() < 12 || sec[0] != 0 {
            return;
        }
        let end = (3 + (usize::from(sec[1] & 0xf) << 8 | usize::from(sec[2])))
            .min(sec.len())
            .saturating_sub(4);
        let mut i = 8;
        while i + 4 <= end {
            let program = u16::from_be_bytes([sec[i], sec[i + 1]]);
            let pid = (u16::from(sec[i + 2] & 0x1f) << 8) | u16::from(sec[i + 3]);
            if program != 0 {
                self.pmt_pid = Some(pid);
                return;
            }
            i += 4;
        }
    }

    fn pmt(&mut self, payload: &[u8], pusi: bool) {
        let Some(sec) = section(payload, pusi) else {
            return;
        };
        if sec.len() < 16 || sec[0] != 2 {
            return;
        }
        let end = (3 + (usize::from(sec[1] & 0xf) << 8 | usize::from(sec[2])))
            .min(sec.len())
            .saturating_sub(4);
        let info = usize::from(sec[10] & 0xf) << 8 | usize::from(sec[11]);
        let mut i = 12 + info;
        while i + 5 <= end {
            let kind = sec[i];
            let pid = (u16::from(sec[i + 1] & 0x1f) << 8) | u16::from(sec[i + 2]);
            let es_info = usize::from(sec[i + 3] & 0xf) << 8 | usize::from(sec[i + 4]);
            let codec = match kind {
                0x1b => Some(VideoCodec::H264),
                0x24 => Some(VideoCodec::Hevc),
                _ => None,
            };
            if let Some(c) = codec {
                if self.video.map(|v| v.0) != Some(pid) {
                    self.video = Some((pid, c));
                    self.pes.clear();
                    self.started = false;
                    self.last_cc = None;
                }
                return;
            }
            i += 5 + es_info;
        }
    }
}

/// Offset of the first byte that starts a run of sync bytes one packet apart.
fn find_sync(b: &[u8]) -> Option<usize> {
    (0..b.len()).find(|&i| {
        b[i] == 0x47
            && (1..=3).all(|k| b.get(i + k * PACKET).is_none_or(|&x| x == 0x47))
            && i + PACKET <= b.len()
    })
}

/// The section of a PSI packet payload (skipping the pointer field).
fn section(payload: &[u8], pusi: bool) -> Option<&[u8]> {
    if !pusi {
        return None;
    }
    let skip = 1 + usize::from(*payload.first()?);
    payload.get(skip..)
}

/// The elementary-stream bytes of the first packet of a PES packet (skips its header).
fn pes_payload(p: &[u8]) -> Option<&[u8]> {
    if p.len() < 9 || p[0] != 0 || p[1] != 0 || p[2] != 1 {
        return None;
    }
    p.get(9 + usize::from(p[8])..)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn annexb_units(es: &[u8]) -> usize {
        // Pictures start at an access unit delimiter (H.264 type 9).
        let mut n = 0;
        let mut i = 0;
        while i + 4 < es.len() {
            if es[i] == 0 && es[i + 1] == 0 && es[i + 2] == 1 && es[i + 3] & 0x1f == 9 {
                n += 1;
                i += 4;
            } else {
                i += 1;
            }
        }
        n
    }

    /// Muxes a real stream with FFmpeg the way Link's sender does, and checks every picture comes out
    /// whole, in order, with the bytes the encoder produced, however the network chops the stream up.
    #[test]
    fn pictures_come_out_whole_whatever_the_chunking() {
        let dir = std::env::temp_dir().join(format!("ferrous-ts-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ts = dir.join("a.ts");
        let es = dir.join("a.h264");
        let made = Command::new("ffmpeg")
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
                "2",
                "-c:v",
                "libx264",
                "-bf",
                "0",
                "-g",
                "30",
                "-tune",
                "zerolatency",
            ])
            .args(["-f", "mpegts", "-flush_packets", "1", "-muxdelay", "0"])
            .arg(&ts)
            .status();
        let Ok(made) = made else {
            eprintln!("no ffmpeg; skipping");
            return;
        };
        assert!(made.success());
        assert!(Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(&ts)
            .args(["-c:v", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264"])
            .arg(&es)
            .status()
            .unwrap()
            .success());
        let ts_bytes = std::fs::read(&ts).unwrap();
        let es_bytes = std::fs::read(&es).unwrap();
        let expected = annexb_units(&es_bytes);
        assert!(expected >= 55, "test stream too short: {expected}");
        for chunk in [188usize, 1, 7, 1000, 4096, ts_bytes.len()] {
            let mut d = Demuxer::new();
            let mut units: Vec<AccessUnit> = Vec::new();
            for c in ts_bytes.chunks(chunk) {
                d.push(c, &mut |u| units.push(u));
            }
            // The last picture is held until the stream ends or the next one starts; the rest are all out.
            assert!(
                units.len() >= expected - 1,
                "chunk {chunk}: {} pictures of {expected}",
                units.len()
            );
            assert!(units.iter().all(|u| u.codec == VideoCodec::H264));
            let joined: Vec<u8> = units.iter().flat_map(|u| u.data.iter().copied()).collect();
            assert_eq!(
                &es_bytes[..joined.len()],
                &joined[..],
                "chunk {chunk}: bytes differ"
            );
            // Each starts with an access unit delimiter: it is a picture boundary.
            assert!(
                units.iter().all(|u| annexb_units(&u.data) == 1),
                "chunk {chunk}: a unit is not one picture"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn garbage_and_cut_streams_never_panic() {
        let mut d = Demuxer::new();
        let mut n = 0;
        let mut x = 12345u32;
        for _ in 0..200 {
            let junk: Vec<u8> = (0..500)
                .map(|_| {
                    x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                    (x >> 24) as u8
                })
                .collect();
            d.push(&junk, &mut |_| n += 1);
        }
        assert_eq!(n, 0);
    }
}
